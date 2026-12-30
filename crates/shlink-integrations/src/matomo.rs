use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::Client;
use shlink_core::config::MatomoConfig;
use shlink_core::short_url::ShortUrlStringifier;
use shlink_core::visit::{VisitLocationDto, VisitType};

use crate::error::{IntegrationError, IntegrationResult};

const MATOMO_TIMEOUT_SECS: u64 = 10;

/// Visit data required to report a single visit to Matomo.
#[derive(Debug, Clone, PartialEq)]
pub struct MatomoVisitData {
    pub visit_type: VisitType,
    pub is_orphan: bool,
    pub short_code: Option<String>,
    pub domain: Option<String>,
    pub short_url_title: Option<String>,
    pub visited_url: Option<String>,
    pub user_agent: String,
    pub referer: String,
    pub date: DateTime<Utc>,
    pub location: Option<VisitLocationDto>,
    pub ip_address: Option<String>,
}

/// Summary of a batch backfill operation (`integration:matomo:send-visits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MatomoBatchResult {
    pub successful_visits: u64,
    pub failed_visits: u64,
}

impl MatomoBatchResult {
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.successful_visits + self.failed_visits
    }

    #[must_use]
    pub const fn has_failures(&self) -> bool {
        self.failed_visits > 0
    }
}

/// Async Matomo Tracking API client.
#[derive(Debug, Clone)]
pub struct MatomoClient {
    client: Client,
    config: MatomoConfig,
    endpoint_url: String,
    site_id: String,
    api_token: String,
    stringifier: ShortUrlStringifier,
}

impl MatomoClient {
    /// Create a `MatomoClient` from `MatomoConfig` and `ShortUrlStringifier`.
    pub fn new(config: MatomoConfig, stringifier: ShortUrlStringifier) -> IntegrationResult<Self> {
        if !config.enabled {
            return Err(IntegrationError::NotConfigured(
                "Matomo integration is disabled".to_string(),
            ));
        }

        let base_url =
            config.base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(
                || IntegrationError::NotConfigured("MATOMO_BASE_URL is not configured".to_string()),
            )?;

        let site_id = config
            .site_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                IntegrationError::NotConfigured("MATOMO_SITE_ID is not configured".to_string())
            })?
            .to_string();

        let api_token = config
            .api_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                IntegrationError::NotConfigured("MATOMO_API_TOKEN is not configured".to_string())
            })?
            .to_string();

        let client = Client::builder()
            .timeout(Duration::from_secs(MATOMO_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(MATOMO_TIMEOUT_SECS))
            .build()
            .map_err(|e| IntegrationError::Http(format!("failed to build HTTP client: {e}")))?;

        let endpoint_url = format!("{}/matomo.php", base_url.trim_end_matches('/'));

        Ok(Self { client, config, endpoint_url, site_id, api_token, stringifier })
    }

    #[must_use]
    pub fn endpoint_url(&self) -> &str {
        &self.endpoint_url
    }

    /// Build the form-encoded Matomo Tracking API parameters for a visit.
    #[must_use]
    pub fn build_params(&self, visit: &MatomoVisitData) -> Vec<(String, String)> {
        let tracked_url = self.resolve_url_to_track(visit);
        let cdt = visit.date.with_timezone(&Utc).format("%Y-%m-%d %H:%M:%S").to_string();
        let action_name = visit.short_url_title.as_deref().unwrap_or("");

        let mut params = vec![
            ("idsite".to_string(), self.site_id.clone()),
            ("rec".to_string(), "1".to_string()),
            ("apiv".to_string(), "1".to_string()),
            ("token_auth".to_string(), self.api_token.clone()),
            ("url".to_string(), tracked_url),
            ("ua".to_string(), visit.user_agent.clone()),
            ("urlref".to_string(), visit.referer.clone()),
            ("cdt".to_string(), cdt),
            ("action_name".to_string(), action_name.to_string()),
        ];

        if let Some(dim_id) = self.config.visit_type_dimension_id {
            params.push((format!("dimension{dim_id}"), visit.visit_type.as_str().to_string()));
        }

        if let Some(dim_id) = self.config.is_orphan_dimension_id {
            params.push((
                format!("dimension{dim_id}"),
                if visit.is_orphan { "true" } else { "false" }.to_string(),
            ));
        }

        if let Some(dim_id) = self.config.visit_domain_dimension_id {
            let domain = self.stringifier.effective_domain(visit.domain.as_deref()).to_string();
            params.push((format!("dimension{dim_id}"), domain));
        }

        if let Some(loc) = &visit.location {
            if !loc.city_name.is_empty() {
                params.push(("city".to_string(), loc.city_name.clone()));
            }
            if !loc.country_code.is_empty() {
                params.push(("country".to_string(), loc.country_code.to_ascii_lowercase()));
            }
            if !loc.is_empty {
                params.push(("lat".to_string(), loc.latitude.to_string()));
                params.push(("long".to_string(), loc.longitude.to_string()));
            }
        }

        if let Some(ip) = visit.ip_address.as_deref().filter(|s| !s.is_empty()) {
            params.push(("cip".to_string(), ip.to_string()));
        }

        params
    }

    /// Track a single visit against `{MATOMO_BASE_URL}/matomo.php`.
    pub async fn track_visit(&self, visit: &MatomoVisitData) -> IntegrationResult<()> {
        let params = self.build_params(visit);
        let response = self
            .client
            .post(&self.endpoint_url)
            .form(&params)
            .send()
            .await
            .map_err(|e| IntegrationError::Matomo(format!("Matomo request failed: {e}")))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(IntegrationError::Matomo(format!(
                "Matomo returned status {status}: {body}"
            )));
        }

        Ok(())
    }

    /// Backfill a collection of visits to Matomo (`integration:matomo:send-visits`).
    /// Continues on individual errors and reports success/failure counts.
    pub async fn send_visits_batch<I, F>(&self, visits: I, mut on_progress: F) -> MatomoBatchResult
    where
        I: IntoIterator<Item = MatomoVisitData>,
        F: FnMut(usize, Result<(), &IntegrationError>),
    {
        let mut result = MatomoBatchResult::default();
        for (idx, visit) in visits.into_iter().enumerate() {
            match self.track_visit(&visit).await {
                Ok(()) => {
                    result.successful_visits += 1;
                    on_progress(idx, Ok(()));
                }
                Err(err) => {
                    result.failed_visits += 1;
                    on_progress(idx, Err(&err));
                }
            }
        }
        result
    }

    fn resolve_url_to_track(&self, visit: &MatomoVisitData) -> String {
        if let Some(short_code) = &visit.short_code {
            return self.stringifier.stringify(short_code, visit.domain.as_deref());
        }
        visit.visited_url.clone().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Form, Router};
    use chrono::TimeZone;
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    type CapturedParams = Arc<Mutex<Vec<HashMap<String, String>>>>;

    #[tokio::test]
    async fn track_visit_posts_expected_matomo_fields_and_dimensions() {
        let captured: CapturedParams = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/matomo.php",
                post(
                    |State(state): State<CapturedParams>,
                     Form(form): Form<Vec<(String, String)>>| async move {
                        let map: HashMap<String, String> = form.into_iter().collect();
                        let fail = map.get("url").is_some_and(|u| u.contains("fail"));
                        state.lock().await.push(map);
                        if fail {
                            StatusCode::INTERNAL_SERVER_ERROR
                        } else {
                            StatusCode::NO_CONTENT
                        }
                    },
                ),
            )
            .with_state(captured.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let cfg = MatomoConfig {
            enabled: true,
            base_url: Some(format!("http://{addr}")),
            site_id: Some("42".to_string()),
            api_token: Some("secret-token".to_string()),
            visit_type_dimension_id: Some(1),
            is_orphan_dimension_id: Some(2),
            visit_domain_dimension_id: Some(3),
        };
        let stringifier = ShortUrlStringifier::from_config("s.test", true, "");
        let client = MatomoClient::new(cfg, stringifier).unwrap();

        let dt = Utc.with_ymd_and_hms(2026, 3, 15, 10, 20, 30).unwrap();
        let visit = MatomoVisitData {
            visit_type: VisitType::ValidShortUrl,
            is_orphan: false,
            short_code: Some("abc".to_string()),
            domain: Some("custom.test".to_string()),
            short_url_title: Some("My Title".to_string()),
            visited_url: Some("https://custom.test/abc".to_string()),
            user_agent: "TestAgent/1.0".to_string(),
            referer: "https://ref.example".to_string(),
            date: dt,
            location: Some(VisitLocationDto::new(
                "Madrid".to_string(),
                "ES".to_string(),
                "Spain".to_string(),
                40.4165,
                -3.7026,
                "Madrid".to_string(),
                "Europe/Madrid".to_string(),
            )),
            ip_address: Some("1.2.3.4".to_string()),
        };

        client.track_visit(&visit).await.unwrap();

        let guard = captured.lock().await;
        assert_eq!(guard.len(), 1);
        let p = &guard[0];
        assert_eq!(p.get("idsite").map(String::as_str), Some("42"));
        assert_eq!(p.get("rec").map(String::as_str), Some("1"));
        assert_eq!(p.get("apiv").map(String::as_str), Some("1"));
        assert_eq!(p.get("token_auth").map(String::as_str), Some("secret-token"));
        assert_eq!(p.get("url").map(String::as_str), Some("https://custom.test/abc"));
        assert_eq!(p.get("ua").map(String::as_str), Some("TestAgent/1.0"));
        assert_eq!(p.get("urlref").map(String::as_str), Some("https://ref.example"));
        assert_eq!(p.get("cdt").map(String::as_str), Some("2026-03-15 10:20:30"));
        assert_eq!(p.get("action_name").map(String::as_str), Some("My Title"));
        assert_eq!(p.get("cip").map(String::as_str), Some("1.2.3.4"));
        assert_eq!(p.get("country").map(String::as_str), Some("es"));
        assert_eq!(p.get("city").map(String::as_str), Some("Madrid"));
        assert_eq!(p.get("lat").map(String::as_str), Some("40.4165"));
        assert_eq!(p.get("long").map(String::as_str), Some("-3.7026"));
        assert_eq!(p.get("dimension1").map(String::as_str), Some("valid_short_url"));
        assert_eq!(p.get("dimension2").map(String::as_str), Some("false"));
        assert_eq!(p.get("dimension3").map(String::as_str), Some("custom.test"));
        drop(guard);

        let orphan_fail = MatomoVisitData {
            visit_type: VisitType::BaseUrl,
            is_orphan: true,
            short_code: None,
            domain: None,
            short_url_title: None,
            visited_url: Some("https://s.test/fail".to_string()),
            user_agent: String::new(),
            referer: String::new(),
            date: dt,
            location: None,
            ip_address: None,
        };
        let batch = client.send_visits_batch(vec![visit, orphan_fail], |_, _| {}).await;
        assert_eq!(batch.successful_visits, 1);
        assert_eq!(batch.failed_visits, 1);
    }
}
