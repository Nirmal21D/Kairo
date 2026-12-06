use std::future::Future;
use std::pin::Pin;

use reqwest::{Client, StatusCode, header};
use telemetry_core::{IngestBatchRequest, IngestBatchResponse, IngestEvent, MAX_BATCH_EVENTS};
use time::OffsetDateTime;

use crate::queue::LocalQueue;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FlushOutcome {
    pub accepted: usize,
    pub duplicates: usize,
    pub quarantined: usize,
    pub highest_confirmed_seq: Option<i64>,
}

/// Uploads queued batches to `POST /v1/ingest`.
/// - `200 OK`: prunes confirmed sequences (`<= highest_confirmed_seq`).
/// - `400 Bad Request`: bisects the batch to quarantine ONLY the offending event(s) and continues.
/// - `413 Payload Too Large`: splits the batch into smaller chunks (or quarantines a single oversized event).
/// - `401` / `5xx` / network errors: returns `Err` without quarantining so the caller backs off and retries.
pub async fn flush_once(
    client: &Client,
    server_url: &str,
    token: &str,
    queue: &LocalQueue,
) -> Result<Option<FlushOutcome>, String> {
    let url = format!("{}/v1/ingest", server_url.trim_end_matches('/'));
    let mut overall = FlushOutcome::default();
    let mut sent_any = false;

    loop {
        let Some(batch) = queue
            .peek_batch(MAX_BATCH_EVENTS)
            .await
            .map_err(|e| format!("queue read failed: {e}"))?
        else {
            break;
        };

        sent_any = true;
        send_slice(client, &url, token, queue, &batch.epoch, &batch.events, &mut overall).await?;
    }

    if sent_any {
        Ok(Some(overall))
    } else {
        Ok(None)
    }
}

fn send_slice<'a>(
    client: &'a Client,
    url: &'a str,
    token: &'a str,
    queue: &'a LocalQueue,
    epoch: &'a str,
    events: &'a [IngestEvent],
    overall: &'a mut FlushOutcome,
) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
    Box::pin(async move {
        if events.is_empty() {
            return Ok(());
        }

        let req_body = IngestBatchRequest {
            epoch: epoch.to_owned(),
            events: events.to_vec(),
        };

        let resp = client
            .post(url)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .json(&req_body)
            .send()
            .await
            .map_err(|e| format!("ingest request error: {}", e.without_url()))?;

        let status = resp.status();
        if status.is_success() {
            let ack: IngestBatchResponse = resp
                .json()
                .await
                .map_err(|e| format!("invalid ingest acknowledgement JSON: {e}"))?;
            overall.accepted += ack.accepted;
            overall.duplicates += ack.duplicates;
            if let Some(confirmed) = ack.highest_confirmed_seq {
                overall.highest_confirmed_seq = Some(
                    overall
                        .highest_confirmed_seq
                        .map_or(confirmed, |cur| cur.max(confirmed)),
                );
                queue
                    .prune_through(confirmed)
                    .await
                    .map_err(|e| format!("queue prune failed: {e}"))?;
            }
            return Ok(());
        }

        let body = resp.text().await.unwrap_or_default();

        if status == StatusCode::BAD_REQUEST || status == StatusCode::PAYLOAD_TOO_LARGE {
            if events.len() == 1 {
                let bad = &events[0];
                let reason = format!("HTTP {}: {}", status.as_u16(), body.trim());
                let now_ms = (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
                tracing::error!(
                    seq = bad.seq,
                    kind = %bad.kind,
                    reason = %reason,
                    "quarantining rejected event so queue is not blocked"
                );
                queue
                    .quarantine_event(bad.seq, &reason, now_ms)
                    .await
                    .map_err(|e| format!("failed to quarantine seq {}: {e}", bad.seq))?;
                overall.quarantined += 1;
                return Ok(());
            }

            let mid = events.len() / 2;
            let (left, right) = events.split_at(mid);
            send_slice(client, url, token, queue, epoch, left, overall).await?;
            send_slice(client, url, token, queue, epoch, right, overall).await?;
            return Ok(());
        }

        // 401 Unauthorized, 5xx, or other transient/auth issues must NOT quarantine events.
        Err(format!("ingest returned HTTP {status}: {body}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use axum::{Json, Router, extract::State, routing::post};
    use serde_json::{Map, json};
    use tokio::net::TcpListener;

    use crate::sampler::PendingEvent;

    fn make_pending(kind: &str, app_or_bad: (&str, &str)) -> PendingEvent {
        let mut metadata = Map::new();
        metadata.insert(app_or_bad.0.to_owned(), json!(app_or_bad.1));
        PendingEvent {
            source: "laptop".to_owned(),
            kind: kind.to_owned(),
            start_utc_ms: 1000,
            end_utc_ms: 2000,
            tz_offset_secs: 19800,
            value: Some(1.0),
            metadata,
        }
    }

    async fn spawn_mock_ingest(
        fail_5xx: Arc<Mutex<bool>>,
    ) -> (String, Arc<Mutex<Vec<i64>>>, tokio::task::JoinHandle<()>) {
        let accepted_seqs = Arc::new(Mutex::new(Vec::<i64>::new()));
        let accepted_clone = accepted_seqs.clone();
        let app = Router::new()
            .route(
                "/v1/ingest",
                post(
                    move |State((flag, log)): State<(Arc<Mutex<bool>>, Arc<Mutex<Vec<i64>>>)>,
                          Json(req): Json<IngestBatchRequest>| async move {
                        if *flag.lock().unwrap() {
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({"error": "server unavailable"})),
                            );
                        }
                        for ev in &req.events {
                            if let Err(err) = ev.validate() {
                                return (StatusCode::BAD_REQUEST, Json(json!({"error": err})));
                            }
                        }
                        let mut guard = log.lock().unwrap();
                        for ev in &req.events {
                            guard.push(ev.seq);
                        }
                        let max_seq = req.events.iter().map(|e| e.seq).max();
                        (
                            StatusCode::OK,
                            Json(json!(IngestBatchResponse {
                                accepted: req.events.len(),
                                duplicates: 0,
                                highest_confirmed_seq: max_seq,
                                flagged_future_timestamps: 0,
                            })),
                        )
                    },
                ),
            )
            .with_state((fail_5xx, accepted_clone));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), accepted_seqs, handle)
    }

    #[tokio::test]
    async fn quarantines_400_event_without_blocking_valid_events_and_retries_5xx() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "telemetry_uploader_test_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let queue = LocalQueue::open(&path).await.unwrap();
        // seq 1 valid, seq 2 disallowed key -> 400, seq 3 valid
        queue
            .enqueue_batch(
                &[
                    make_pending("app_focus", ("app", "code.exe")),
                    make_pending("app_focus", ("window_title", "Secret Title")),
                    make_pending("app_focus", ("app", "wezterm.exe")),
                ],
                2000,
                10_000,
            )
            .await
            .unwrap();

        let fail_5xx = Arc::new(Mutex::new(true));
        let (server_url, accepted_seqs, handle) = spawn_mock_ingest(fail_5xx.clone()).await;
        let client = Client::new();

        // 503 Service Unavailable must NOT quarantine anything; all 3 stay in outbound_queue.
        let err = flush_once(&client, &server_url, "tok-test", &queue)
            .await
            .unwrap_err();
        assert!(err.contains("503"));
        assert_eq!(queue.pending_count().await.unwrap(), 3);
        assert_eq!(queue.quarantine_count().await.unwrap(), 0);

        // Once server recovers, seq 2 (400) is quarantined while seq 1 and seq 3 succeed!
        *fail_5xx.lock().unwrap() = false;
        let outcome = flush_once(&client, &server_url, "tok-test", &queue)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome.accepted, 2);
        assert_eq!(outcome.quarantined, 1);
        assert_eq!(*accepted_seqs.lock().unwrap(), vec![1, 3]);
        assert_eq!(queue.pending_count().await.unwrap(), 0);
        assert_eq!(queue.quarantine_count().await.unwrap(), 1);

        handle.abort();
        queue.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
