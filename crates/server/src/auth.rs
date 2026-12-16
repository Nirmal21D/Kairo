use std::fmt::Write as _;

use axum::{
    Form,
    body::Body,
    extract::State,
    http::{HeaderMap, Request, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use maud::{DOCTYPE, PreEscaped, html};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

use crate::devices;

pub const CONNECTOR_OWNER_AUTH: &str = "__owner_auth";
const SESSION_COOKIE_NAME: &str = "kairo_session";
const SESSION_TTL_MS: i64 = 30 * 86_400_000;
const PBKDF_ROUNDS: u32 = 100_000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OwnerAuthRecord {
    #[serde(default)]
    pub password_hash: Option<String>,
    #[serde(default)]
    pub session_secret: String,
}

#[derive(Debug, Clone)]
pub struct AuthRuntimeConfig {
    pub password_hash: Option<String>,
    pub session_secret: String,
    pub trust_tailscale_serve: bool,
    pub allowed_tailscale_user: Option<String>,
}

impl AuthRuntimeConfig {
    pub fn is_enforced(&self) -> bool {
        self.trust_tailscale_serve || self.password_hash.is_some()
    }
}

pub fn generate_hex_secret(bytes_len: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes_len];
    getrandom::getrandom(&mut buf).map_err(|e| format!("CSPRNG failed: {e}"))?;
    Ok(bytes_to_hex(&buf))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut block_key = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        block_key[..32].copy_from_slice(&digest);
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= block_key[i];
        opad[i] ^= block_key[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

/// Iterated SHA-256 salted password hash (`v1$<salt_hex>$<hash_hex>`).
pub fn hash_password(password: &str) -> Result<String, String> {
    if password.len() < 8 {
        return Err("password must be at least 8 characters".to_owned());
    }
    let salt = generate_hex_secret(16)?;
    let derived = derive_password_digest(&salt, password);
    Ok(format!("v1${salt}${derived}"))
}

fn derive_password_digest(salt: &str, password: &str) -> String {
    let mut acc = hmac_sha256(salt.as_bytes(), password.as_bytes());
    for round in 0..PBKDF_ROUNDS {
        let mut h = Sha256::new();
        h.update(acc);
        h.update(salt.as_bytes());
        h.update(round.to_le_bytes());
        acc = h.finalize().into();
    }
    bytes_to_hex(&acc)
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let mut parts = stored.split('$');
    let Some("v1") = parts.next() else {
        return false;
    };
    let Some(salt) = parts.next() else {
        return false;
    };
    let Some(expected_hex) = parts.next() else {
        return false;
    };
    if parts.next().is_some() || salt.is_empty() || expected_hex.is_empty() {
        return false;
    }
    let actual_hex = derive_password_digest(salt, password);
    constant_time_eq(actual_hex.as_bytes(), expected_hex.as_bytes())
}

pub fn sign_session_token(secret: &str, exp_utc_ms: i64) -> String {
    let payload = exp_utc_ms.to_string();
    let sig = bytes_to_hex(&hmac_sha256(secret.as_bytes(), payload.as_bytes()));
    format!("{payload}.{sig}")
}

pub fn verify_session_token(secret: &str, token: &str, now_ms: i64) -> bool {
    let Some((exp_str, sig_hex)) = token.trim().split_once('.') else {
        return false;
    };
    let Ok(exp_ms) = exp_str.parse::<i64>() else {
        return false;
    };
    if exp_ms < now_ms {
        return false;
    }
    let expected = bytes_to_hex(&hmac_sha256(secret.as_bytes(), exp_str.as_bytes()));
    constant_time_eq(sig_hex.as_bytes(), expected.as_bytes())
}

pub async fn load_auth_config(pool: &SqlitePool) -> Result<AuthRuntimeConfig, sqlx::Error> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT cursor FROM connector_state WHERE connector = ?;")
            .bind(CONNECTOR_OWNER_AUTH)
            .fetch_optional(pool)
            .await?;

    let mut rec = row
        .and_then(|(c,)| c)
        .and_then(|raw| serde_json::from_str::<OwnerAuthRecord>(&raw).ok())
        .unwrap_or_default();

    if let Ok(env_hash) = std::env::var("KAIRO_OWNER_PASSWORD_HASH") {
        let trimmed = env_hash.trim();
        if !trimmed.is_empty() {
            rec.password_hash = Some(trimmed.to_owned());
        }
    }
    if let Ok(env_sec) = std::env::var("KAIRO_SESSION_SECRET") {
        let trimmed = env_sec.trim();
        if !trimmed.is_empty() {
            rec.session_secret = trimmed.to_owned();
        }
    }

    let trust_tailscale_serve = std::env::var("KAIRO_TRUST_TAILSCALE_SERVE")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let allowed_tailscale_user = std::env::var("KAIRO_ALLOWED_TAILSCALE_USER")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    Ok(AuthRuntimeConfig {
        password_hash: rec.password_hash,
        session_secret: rec.session_secret,
        trust_tailscale_serve,
        allowed_tailscale_user,
    })
}

pub async fn set_owner_password(
    pool: &SqlitePool,
    password: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let hash = hash_password(password)?;
    let existing = load_auth_config(pool).await?;
    let session_secret = if existing.session_secret.is_empty() {
        generate_hex_secret(32)?
    } else {
        existing.session_secret
    };
    let rec = OwnerAuthRecord {
        password_hash: Some(hash),
        session_secret,
    };
    let json_str = serde_json::to_string(&rec)?;
    let now_ms = devices::now_utc_ms();

    sqlx::query(
        "INSERT INTO connector_state (connector, cursor, backfill_done, updated_at_utc_ms)
         VALUES (?, ?, 1, ?)
         ON CONFLICT(connector) DO UPDATE SET
            cursor = excluded.cursor,
            updated_at_utc_ms = excluded.updated_at_utc_ms;",
    )
    .bind(CONNECTOR_OWNER_AUTH)
    .bind(json_str)
    .bind(now_ms)
    .execute(pool)
    .await?;

    Ok(())
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let (k, v) = part.trim().split_once('=')?;
        if k.trim() == name {
            return Some(v.trim());
        }
    }
    None
}

fn is_authenticated(headers: &HeaderMap, cfg: &AuthRuntimeConfig, now_ms: i64) -> bool {
    if cfg.trust_tailscale_serve
        && let Some(ts_user) = headers
            .get("tailscale-user-login")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return cfg
            .allowed_tailscale_user
            .as_deref()
            .is_none_or(|allowed| allowed.eq_ignore_ascii_case(ts_user));
    }

    if !cfg.session_secret.is_empty()
        && let Some(cookie_val) = extract_cookie(headers, SESSION_COOKIE_NAME)
        && verify_session_token(&cfg.session_secret, cookie_val, now_ms)
    {
        return true;
    }

    false
}

/// Axum middleware enforcing Owner Auth (Session Cookie or Tailscale Serve header) when configured.
pub async fn require_owner_auth(
    State(pool): State<SqlitePool>,
    req: Request<Body>,
    next: Next,
) -> Result<Response, Response> {
    let cfg = load_auth_config(&pool).await.map_err(|e| {
        tracing::error!(error = %e, "failed loading owner auth config");
        if req.uri().path().starts_with("/v1/") {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": "internal server error" })),
            )
                .into_response()
        } else {
            (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response()
        }
    })?;

    if !cfg.is_enforced() {
        return Ok(next.run(req).await);
    }

    let now_ms = devices::now_utc_ms();
    if is_authenticated(req.headers(), &cfg, now_ms) {
        return Ok(next.run(req).await);
    }

    let path = req.uri().path();
    if path.starts_with("/v1/") {
        return Err((
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "authentication required" })),
        )
            .into_response());
    }

    if req.headers().contains_key("hx-request") {
        return Err((
            StatusCode::UNAUTHORIZED,
            [(header::HeaderName::from_static("hx-redirect"), "/login")],
            "",
        )
            .into_response());
    }

    Err(Redirect::to("/login").into_response())
}

#[derive(Debug, Deserialize)]
pub struct LoginForm {
    pub password: String,
}

pub async fn login_page() -> Html<String> {
    Html(render_login_page(None).into_string())
}

pub async fn login_submit(
    State(pool): State<SqlitePool>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Result<Response, Response> {
    let cfg = load_auth_config(&pool).await.map_err(|_| {
        (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response()
    })?;

    let Some(ref expected_hash) = cfg.password_hash else {
        return Ok(Redirect::to("/").into_response());
    };
    if cfg.session_secret.is_empty() || !verify_password(&form.password, expected_hash) {
        return Ok((
            StatusCode::UNAUTHORIZED,
            Html(render_login_page(Some("Invalid password")).into_string()),
        )
            .into_response());
    }

    let now_ms = devices::now_utc_ms();
    let token = sign_session_token(&cfg.session_secret, now_ms + SESSION_TTL_MS);
    let is_https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.eq_ignore_ascii_case("https"));
    let secure_attr = if is_https { "; Secure" } else { "" };
    let cookie = format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000{secure_attr}"
    );

    let mut resp = Redirect::to("/").into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        header::HeaderValue::from_str(&cookie).unwrap(),
    );
    Ok(resp)
}

pub async fn logout_submit() -> Response {
    let mut resp = Redirect::to("/login").into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        header::HeaderValue::from_static(
            "kairo_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0",
        ),
    );
    resp
}

fn render_login_page(error: Option<&str>) -> maud::Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { "Kairo — Sign In" }
                style {
                    (PreEscaped(r#"
                    * { box-sizing: border-box; }
                    body {
                      margin: 0; min-height: 100vh; display: grid; place-items: center;
                      background: #fafafa; color: #111111;
                      font-family: "Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
                    }
                    .login-card {
                      width: min(380px, 92vw); background: #ffffff;
                      border: 1px solid #e4e4e7; border-radius: 16px; padding: 28px;
                    }
                    h1 { margin: 0 0 6px; font-size: 1.25rem; font-weight: 700; }
                    p { margin: 0 0 18px; font-size: 0.86rem; color: #52525b; }
                    .err {
                      margin-bottom: 12px; padding: 8px 12px; border-radius: 10px;
                      background: rgba(220, 38, 38, 0.1); color: #dc2626; font-size: 0.82rem; font-weight: 600;
                    }
                    label { display: block; font-size: 0.78rem; font-weight: 600; color: #52525b; margin-bottom: 6px; }
                    input[type=password] {
                      width: 100%; padding: 10px 12px; border-radius: 10px;
                      border: 1px solid #e4e4e7; font-size: 0.92rem; margin-bottom: 14px;
                    }
                    button {
                      width: 100%; padding: 10px 14px; border-radius: 10px; border: none;
                      background: #2563eb; color: #ffffff; font-weight: 650; font-size: 0.9rem; cursor: pointer;
                    }
                    "#))
                }
            }
            body {
                main class="login-card" {
                    h1 { "Kairo" }
                    p { "Sign in to view your telemetry hub." }
                    @if let Some(msg) = error {
                        div class="err" { (msg) }
                    }
                    form method="post" action="/login" {
                        label for="pw" { "Owner password" }
                        input id="pw" type="password" name="password" autofocus required;
                        button type="submit" { "Sign In" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_router, db};
    use tower::ServiceExt;

    #[test]
    fn password_hash_and_session_token_round_trip() {
        let hash = hash_password("correct-horse-battery").unwrap();
        assert!(verify_password("correct-horse-battery", &hash));
        assert!(!verify_password("wrong-password", &hash));

        let tok = sign_session_token("super-secret-key", 2_000_000);
        assert!(verify_session_token("super-secret-key", &tok, 1_500_000));
        assert!(!verify_session_token("super-secret-key", &tok, 2_500_000));
        assert!(!verify_session_token("other-key", &tok, 1_500_000));
    }

    #[tokio::test]
    async fn owner_auth_protects_dashboard_and_read_apis_when_configured() {
        let pool = db::open_pool(std::path::Path::new(":memory:")).await.unwrap();
        set_owner_password(&pool, "my-strong-passphrase").await.unwrap();

        let app = build_router(pool);

        // Unauthenticated HTML redirects to /login; /v1/events returns 401; /health stays 200.
        let health = app
            .clone()
            .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);

        let dash = app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(dash.status(), StatusCode::SEE_OTHER);
        assert_eq!(dash.headers().get(header::LOCATION).unwrap(), "/login");

        let api_unauth = app
            .clone()
            .oneshot(Request::builder().uri("/v1/events").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(api_unauth.status(), StatusCode::UNAUTHORIZED);

        // Login with valid password issues kairo_session cookie.
        let login = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/login")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from("password=my-strong-passphrase"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::SEE_OTHER);
        let set_cookie = login
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();

        let api_auth = app
            .oneshot(
                Request::builder()
                    .uri("/v1/events")
                    .header(header::COOKIE, set_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(api_auth.status(), StatusCode::OK);
    }
}
