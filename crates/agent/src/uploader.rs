use reqwest::{Client, header};
use telemetry_core::{IngestBatchResponse, MAX_BATCH_EVENTS};

use crate::queue::LocalQueue;

/// Uploads up to `MAX_BATCH_EVENTS` queued events to `POST /v1/ingest` and prunes
/// only up through the server's `highest_confirmed_seq`.
pub async fn flush_once(
    client: &Client,
    server_url: &str,
    token: &str,
    queue: &LocalQueue,
) -> Result<Option<IngestBatchResponse>, String> {
    let mut last_ack = None;
    let url = format!("{}/v1/ingest", server_url.trim_end_matches('/'));

    loop {
        let Some(batch) = queue
            .peek_batch(MAX_BATCH_EVENTS)
            .await
            .map_err(|e| format!("queue read failed: {e}"))?
        else {
            break;
        };

        let resp = client
            .post(&url)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .json(&batch)
            .send()
            .await
            .map_err(|e| format!("ingest request error: {}", e.without_url()))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("ingest returned HTTP {status}: {body}"));
        }

        let ack: IngestBatchResponse = resp
            .json()
            .await
            .map_err(|e| format!("invalid ingest acknowledgement JSON: {e}"))?;

        if let Some(confirmed) = ack.highest_confirmed_seq {
            queue
                .prune_through(confirmed)
                .await
                .map_err(|e| format!("queue prune failed: {e}"))?;
        }

        last_ack = Some(ack);
    }

    Ok(last_ack)
}
