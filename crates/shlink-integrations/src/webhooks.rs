use std::time::Duration;

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use shlink_core::config::{WebhookConfig, WebhookEndpoint};
use shlink_core::serde_dates::atom_date;

use crate::error::{IntegrationError, IntegrationResult};

type HmacSha256 = Hmac<Sha256>;

const WEBHOOK_TIMEOUT_SECS: u64 = 5;
const WEBHOOK_USER_AGENT: &str = "Shlink-RS";
const MAX_RETRIES: usize = 2;
const INITIAL_BACKOFF_MS: u64 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookEventKind {
    ShortUrlCreated,
    VisitCreated,
    OrphanVisitCreated,
}

impl WebhookEventKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShortUrlCreated => "short_url_created",
            Self::VisitCreated => "visit_created",
            Self::OrphanVisitCreated => "orphan_visit_created",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookPayload {
    pub event: WebhookEventKind,
    #[serde(with = "atom_date")]
    pub timestamp: DateTime<Utc>,
    pub data: Value,
}

/// Async webhook HTTP dispatcher with HMAC signing and exponential-backoff retries.
#[derive(Debug, Clone)]
pub struct WebhookDispatcher {
    client: Client,
    endpoints: Vec<WebhookEndpoint>,
    retry_base_delay: Duration,
}

impl WebhookDispatcher {
    /// Construct a `WebhookDispatcher` from `WebhookConfig`.
    pub fn new(config: WebhookConfig) -> IntegrationResult<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(WEBHOOK_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(WEBHOOK_TIMEOUT_SECS))
            .user_agent(WEBHOOK_USER_AGENT)
            .build()
            .map_err(|e| IntegrationError::Http(format!("failed to build HTTP client: {e}")))?;

        let endpoints = config.endpoints.into_iter().filter(|e| !e.url.trim().is_empty()).collect();

        Ok(Self { client, endpoints, retry_base_delay: Duration::from_millis(INITIAL_BACKOFF_MS) })
    }

    /// Override retry base delay (useful for deterministic fast tests).
    #[must_use]
    pub const fn with_retry_base_delay(mut self, delay: Duration) -> Self {
        self.retry_base_delay = delay;
        self
    }

    #[must_use]
    pub fn is_enabled(&self) -> bool {
        !self.endpoints.is_empty()
    }

    #[must_use]
    pub fn endpoints(&self) -> &[WebhookEndpoint] {
        &self.endpoints
    }

    /// Dispatch a webhook event to all configured endpoints concurrently.
    /// Returns per-endpoint errors if any endpoint failed after retries.
    pub async fn dispatch(
        &self,
        event: WebhookEventKind,
        data: Value,
    ) -> Vec<(String, IntegrationError)> {
        if self.endpoints.is_empty() {
            return Vec::new();
        }

        let payload = WebhookPayload { event, timestamp: Utc::now(), data };
        let body = match serde_json::to_vec(&payload) {
            Ok(b) => b,
            Err(e) => {
                return vec![("*".to_string(), IntegrationError::Serialization(e))];
            }
        };

        let mut failures = Vec::new();
        for endpoints in self.endpoints.chunks(8) {
            let mut set = tokio::task::JoinSet::new();
            for endpoint in endpoints {
                let endpoint = endpoint.clone();
                let client = self.client.clone();
                let body_clone = body.clone();
                let base_delay = self.retry_base_delay;
                set.spawn(async move {
                    let url = endpoint.url.clone();
                    let res = send_with_retries(&client, &endpoint, &body_clone, base_delay).await;
                    (url, res)
                });
            }

            while let Some(joined) = set.join_next().await {
                match joined {
                    Ok((_url, Ok(()))) => {}
                    Ok((url, Err(err))) => failures.push((url, err)),
                    Err(join_err) => failures.push((
                        "*".to_string(),
                        IntegrationError::Webhook(format!("webhook task panicked: {join_err}")),
                    )),
                }
            }
        }
        failures
    }
}

/// Compute `sha256=<hex>` HMAC-SHA256 signature for a webhook payload body.
pub fn compute_hmac_signature(secret: &str, body: &[u8]) -> IntegrationResult<String> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| IntegrationError::Webhook(format!("invalid HMAC secret: {e}")))?;
    mac.update(body);
    Ok(format!("sha256={}", hex::encode(mac.finalize().into_bytes())))
}

async fn send_with_retries(
    client: &Client,
    endpoint: &WebhookEndpoint,
    body: &[u8],
    base_delay: Duration,
) -> IntegrationResult<()> {
    let signature = endpoint
        .secret
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| compute_hmac_signature(s, body))
        .transpose()?;

    let mut attempt = 0usize;
    loop {
        let mut req = client
            .post(&endpoint.url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::USER_AGENT, WEBHOOK_USER_AGENT)
            .body(body.to_vec());

        if let Some(sig) = &signature {
            req = req.header("X-Shlink-Signature", sig);
        }

        let result = req.send().await;
        let retryable_err = match result {
            Ok(resp) if resp.status().is_success() => return Ok(()),
            Ok(resp) => {
                let status = resp.status();
                let resp_body = resp.text().await.unwrap_or_default();
                let err = IntegrationError::Webhook(format!(
                    "webhook endpoint '{}' returned status {status}: {resp_body}",
                    endpoint.url
                ));
                if !(status.is_server_error() || status.as_u16() == 429) {
                    return Err(err);
                }
                err
            }
            Err(e) => {
                IntegrationError::Webhook(format!("webhook POST to '{}' failed: {e}", endpoint.url))
            }
        };

        if attempt >= MAX_RETRIES {
            return Err(retryable_err);
        }

        let shift = u32::try_from(attempt).unwrap_or(0);
        let delay = base_delay.saturating_mul(1_u32 << shift);
        tokio::time::sleep(delay).await;
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    #[derive(Clone, Default)]
    struct MockWebhookState {
        attempts: Arc<AtomicUsize>,
        fail_until_attempt: usize,
        last_headers: Arc<Mutex<Vec<(String, String)>>>,
        last_body: Arc<Mutex<Vec<u8>>>,
    }

    #[tokio::test]
    async fn dispatches_signed_payload_and_retries_on_5xx() {
        let state = MockWebhookState {
            attempts: Arc::new(AtomicUsize::new(0)),
            fail_until_attempt: 2,
            last_headers: Arc::new(Mutex::new(Vec::new())),
            last_body: Arc::new(Mutex::new(Vec::new())),
        };

        let app = Router::new()
            .route(
                "/hook",
                post(
                    |State(st): State<MockWebhookState>, headers: HeaderMap, body: Bytes| async move {
                        let current = st.attempts.fetch_add(1, Ordering::SeqCst) + 1;
                        let collected: Vec<(String, String)> = headers
                            .iter()
                            .filter_map(|(k, v)| {
                                v.to_str().ok().map(|s| (k.as_str().to_string(), s.to_string()))
                            })
                            .collect();
                        *st.last_headers.lock().await = collected;
                        *st.last_body.lock().await = body.to_vec();

                        if current <= st.fail_until_attempt {
                            StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            StatusCode::OK
                        }
                    },
                ),
            )
            .with_state(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let cfg = WebhookConfig {
            endpoints: vec![WebhookEndpoint {
                url: format!("http://{addr}/hook"),
                secret: Some("whsec_test123".to_string()),
            }],
        };

        let dispatcher =
            WebhookDispatcher::new(cfg).unwrap().with_retry_base_delay(Duration::from_millis(5));

        let failures = dispatcher
            .dispatch(WebhookEventKind::ShortUrlCreated, serde_json::json!({"shortCode": "xyz"}))
            .await;

        assert!(failures.is_empty(), "expected retries to succeed, got: {failures:?}");
        assert_eq!(state.attempts.load(Ordering::SeqCst), 3);

        let body_bytes = state.last_body.lock().await.clone();
        let expected_sig = compute_hmac_signature("whsec_test123", &body_bytes).unwrap();
        let headers = state.last_headers.lock().await.clone();
        assert!(headers.iter().any(|(k, v)| k == "user-agent" && v == "Shlink-RS"));
        assert!(headers.iter().any(|(k, v)| k == "x-shlink-signature" && v == &expected_sig));

        let parsed: WebhookPayload = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(parsed.event, WebhookEventKind::ShortUrlCreated);
        assert_eq!(parsed.data, serde_json::json!({"shortCode": "xyz"}));
    }

    #[tokio::test]
    async fn does_not_retry_on_400_and_reports_failure() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/bad",
                post(|State(cnt): State<Arc<AtomicUsize>>| async move {
                    cnt.fetch_add(1, Ordering::SeqCst);
                    StatusCode::BAD_REQUEST
                }),
            )
            .with_state(attempts.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dispatcher = WebhookDispatcher::new(WebhookConfig {
            endpoints: vec![WebhookEndpoint { url: format!("http://{addr}/bad"), secret: None }],
        })
        .unwrap()
        .with_retry_base_delay(Duration::from_millis(1));

        let failures =
            dispatcher.dispatch(WebhookEventKind::OrphanVisitCreated, serde_json::json!({})).await;

        assert_eq!(failures.len(), 1);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }
}
