use std::time::Duration;

use chrono::{DateTime, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shlink_core::config::{MercureConfig, MercureVersion};
use shlink_core::error::CoreError;
use shlink_core::realtime::RealTimeUpdate;
use shlink_core::serde_dates::atom_date;

use crate::error::{IntegrationError, IntegrationResult};

const JWT_ISSUER: &str = "Shlink";
const JWT_TTL_HOURS: i64 = 24;
pub const MERCURE_AUTH_DETAIL_TYPE: &str = "https://mercure.rocks/authorization-detail";

/// Response payload for `GET /rest/v{v}/mercure-info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MercureInfo {
    pub mercure_hub_url: String,
    pub token: String,
    #[serde(default)]
    pub jwt: String,
    #[serde(with = "atom_date")]
    pub jwt_expiration: DateTime<Utc>,
    pub version: MercureVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MercureClaim {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publish: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MercureTopicMatch {
    #[serde(rename = "match")]
    pub match_pattern: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MercureAuthorizationDetail {
    #[serde(rename = "type")]
    pub detail_type: String,
    pub actions: Vec<String>,
    pub topics: Vec<MercureTopicMatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MercureJwtClaims {
    pub iss: String,
    pub iat: i64,
    pub exp: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aud: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mercure: Option<MercureClaim>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authorization_details: Option<Vec<MercureAuthorizationDetail>>,
}

/// Normalize a Mercure hub base URL to `{hub_base}/.well-known/mercure`.
#[must_use]
pub fn normalize_mercure_hub_endpoint(hub_base: &str) -> String {
    let trimmed = hub_base.trim().trim_end_matches('/');
    if trimmed.ends_with("/.well-known/mercure") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/.well-known/mercure")
    }
}

/// Build an HS256 Mercure JWT for either subscribing or publishing.
pub fn build_mercure_jwt(
    jwt_secret: &str,
    version: MercureVersion,
    aud: Option<&str>,
    subscribe: Option<Vec<String>>,
    publish: Option<Vec<String>>,
    now: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> IntegrationResult<String> {
    if jwt_secret.trim().is_empty() {
        return Err(IntegrationError::Mercure("MERCURE_JWT_SECRET cannot be empty".to_string()));
    }

    let claims = build_jwt_claims(version, aud, subscribe, publish, now, expires_at);
    let mut header = Header::new(Algorithm::HS256);
    header.typ = Some(match version {
        MercureVersion::Stable => "at+jwt".to_string(),
        MercureVersion::Legacy => "JWT".to_string(),
    });
    encode(&header, &claims, &EncodingKey::from_secret(jwt_secret.as_bytes()))
        .map_err(|e| IntegrationError::Mercure(format!("failed to encode Mercure JWT: {e}")))
}

#[must_use]
pub fn build_jwt_claims(
    version: MercureVersion,
    aud: Option<&str>,
    subscribe: Option<Vec<String>>,
    publish: Option<Vec<String>>,
    now: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> MercureJwtClaims {
    let normalized_aud =
        aud.map(str::trim).filter(|s| !s.is_empty()).map(normalize_mercure_hub_endpoint);

    match version {
        MercureVersion::Legacy => MercureJwtClaims {
            iss: JWT_ISSUER.to_string(),
            iat: now.timestamp(),
            exp: expires_at.timestamp(),
            aud: normalized_aud,
            mercure: Some(MercureClaim { subscribe, publish }),
            authorization_details: None,
        },
        MercureVersion::Stable => {
            let mut details = Vec::new();
            if let Some(sub_topics) = subscribe {
                details.push(MercureAuthorizationDetail {
                    detail_type: MERCURE_AUTH_DETAIL_TYPE.to_string(),
                    actions: vec!["subscribe".to_string()],
                    topics: sub_topics
                        .into_iter()
                        .map(|match_pattern| MercureTopicMatch { match_pattern })
                        .collect(),
                });
            }
            if let Some(pub_topics) = publish {
                details.push(MercureAuthorizationDetail {
                    detail_type: MERCURE_AUTH_DETAIL_TYPE.to_string(),
                    actions: vec!["publish".to_string()],
                    topics: pub_topics
                        .into_iter()
                        .map(|match_pattern| MercureTopicMatch { match_pattern })
                        .collect(),
                });
            }

            MercureJwtClaims {
                iss: JWT_ISSUER.to_string(),
                iat: now.timestamp(),
                exp: expires_at.timestamp(),
                aud: normalized_aud,
                mercure: None,
                authorization_details: Some(details),
            }
        }
    }
}

/// Build the subscription token for `GET /rest/v{v}/mercure-info`.
pub fn build_subscriber_jwt(
    jwt_secret: &str,
    version: MercureVersion,
    hub_endpoint: Option<&str>,
    now: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> IntegrationResult<String> {
    let targets = vec!["*".to_string()];
    build_mercure_jwt(jwt_secret, version, hub_endpoint, Some(targets), None, now, expires_at)
}

/// Build the publisher token used by Shlink when posting updates to the Mercure hub.
pub fn build_publisher_jwt(
    jwt_secret: &str,
    version: MercureVersion,
    hub_endpoint: Option<&str>,
    now: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> IntegrationResult<String> {
    let targets = vec!["*".to_string()];
    build_mercure_jwt(jwt_secret, version, hub_endpoint, None, Some(targets), now, expires_at)
}

/// Build `MercureInfo` from `MercureConfig`, returning `CoreError::MercureNotConfigured` (HTTP 501)
/// if Mercure is disabled or missing required hub URL / JWT secret.
pub fn build_mercure_info(config: &MercureConfig) -> Result<MercureInfo, CoreError> {
    if !config.enabled {
        return Err(CoreError::MercureNotConfigured);
    }

    let public_hub_url = config
        .public_hub_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(CoreError::MercureNotConfigured)?;

    let jwt_secret = config
        .jwt_secret
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or(CoreError::MercureNotConfigured)?;

    let hub_endpoint = normalize_mercure_hub_endpoint(public_hub_url);
    let now = Utc::now();
    let expires_at = now + chrono::Duration::hours(JWT_TTL_HOURS);

    let token =
        build_subscriber_jwt(jwt_secret, config.version, Some(&hub_endpoint), now, expires_at)
            .map_err(|e| CoreError::Internal(e.to_string()))?;

    Ok(MercureInfo {
        mercure_hub_url: hub_endpoint,
        jwt: token.clone(),
        token,
        jwt_expiration: expires_at,
        version: config.version,
    })
}

/// Async Mercure hub publisher.
#[derive(Debug, Clone)]
pub struct MercurePublisher {
    client: Client,
    hub_endpoint: String,
    jwt_secret: String,
    version: MercureVersion,
}

impl MercurePublisher {
    /// Construct a `MercurePublisher` from `MercureConfig`.
    pub fn new(config: &MercureConfig) -> IntegrationResult<Self> {
        if !config.enabled {
            return Err(IntegrationError::NotConfigured(
                "Mercure integration is disabled".to_string(),
            ));
        }

        let hub_base = config
            .internal_hub_url
            .as_deref()
            .or(config.public_hub_url.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                IntegrationError::NotConfigured(
                    "MERCURE_INTERNAL_HUB_URL is not configured".to_string(),
                )
            })?;

        let jwt_secret = config
            .jwt_secret
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                IntegrationError::NotConfigured("MERCURE_JWT_SECRET is not configured".to_string())
            })?
            .to_string();

        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| IntegrationError::Http(format!("failed to build HTTP client: {e}")))?;

        Ok(Self {
            client,
            hub_endpoint: normalize_mercure_hub_endpoint(hub_base),
            jwt_secret,
            version: config.version,
        })
    }

    #[must_use]
    pub fn hub_endpoint(&self) -> &str {
        &self.hub_endpoint
    }

    /// Publish an update (`topic` + `data`) to the Mercure hub using `application/x-www-form-urlencoded`
    /// and a short-lived HS256 publisher JWT.
    pub async fn publish(&self, topic: &str, data: &Value) -> IntegrationResult<()> {
        let now = Utc::now();
        let expires_at = now + chrono::Duration::hours(JWT_TTL_HOURS);
        let jwt = build_publisher_jwt(
            &self.jwt_secret,
            self.version,
            Some(&self.hub_endpoint),
            now,
            expires_at,
        )?;
        let serialized_data = serde_json::to_string(data)?;

        let response = self
            .client
            .post(&self.hub_endpoint)
            .bearer_auth(jwt)
            .form(&[("topic", topic), ("data", serialized_data.as_str()), ("private", "on")])
            .send()
            .await
            .map_err(|e| IntegrationError::Mercure(format!("Mercure POST failed: {e}")))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(IntegrationError::Mercure(format!(
                "Mercure hub returned status {status}: {body}"
            )));
        }

        Ok(())
    }

    /// Convenience helper to publish a `RealTimeUpdate`.
    pub async fn publish_update(&self, update: &RealTimeUpdate) -> IntegrationResult<()> {
        self.publish(&update.topic, &update.payload).await
    }
}

#[cfg(test)]
mod tests {
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::{Form, Router};
    use jsonwebtoken::{DecodingKey, Validation, decode, decode_header};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    #[test]
    fn build_mercure_info_returns_501_when_unconfigured() {
        let disabled = MercureConfig::default();
        assert_eq!(build_mercure_info(&disabled), Err(CoreError::MercureNotConfigured));

        let missing_secret = MercureConfig {
            enabled: true,
            public_hub_url: Some("https://hub.example.com".to_string()),
            internal_hub_url: None,
            jwt_secret: None,
            version: MercureVersion::Stable,
        };
        assert_eq!(build_mercure_info(&missing_secret), Err(CoreError::MercureNotConfigured));
    }

    #[test]
    fn build_mercure_info_emits_legacy_and_stable_v1_jwts() {
        let secret = "super-secret-signing-key-32-chars!!";
        let expected_aud = "https://mercure.example.com/.well-known/mercure";

        // Legacy (v0.x): typ="JWT", mercure={subscribe:["*"]}
        let legacy_cfg = MercureConfig {
            enabled: true,
            public_hub_url: Some("https://mercure.example.com/".to_string()),
            internal_hub_url: Some("http://mercure:80".to_string()),
            jwt_secret: Some(secret.to_string()),
            version: MercureVersion::Legacy,
        };
        let legacy_info = build_mercure_info(&legacy_cfg).unwrap();
        assert_eq!(legacy_info.mercure_hub_url, expected_aud);
        assert_eq!(legacy_info.version, MercureVersion::Legacy);

        let legacy_header = decode_header(&legacy_info.token).unwrap();
        assert_eq!(legacy_header.typ.as_deref(), Some("JWT"));

        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_issuer(&["Shlink"]);
        validation.set_audience(&[expected_aud]);
        let decoded_legacy = decode::<MercureJwtClaims>(
            &legacy_info.token,
            &DecodingKey::from_secret(secret.as_bytes()),
            &validation,
        )
        .unwrap();
        assert_eq!(decoded_legacy.claims.iss, "Shlink");
        assert_eq!(decoded_legacy.claims.aud.as_deref(), Some(expected_aud));
        assert_eq!(
            decoded_legacy.claims.mercure.as_ref().and_then(|m| m.subscribe.as_ref()),
            Some(&vec!["*".to_string()])
        );
        assert!(decoded_legacy.claims.authorization_details.is_none());

        // Stable (v1+): typ="at+jwt", aud=hub_url, authorization_details=[{type, actions:["subscribe"], topics:[{match:"*"}]}]
        let stable_cfg = MercureConfig { version: MercureVersion::Stable, ..legacy_cfg };
        let stable_info = build_mercure_info(&stable_cfg).unwrap();
        assert_eq!(stable_info.mercure_hub_url, expected_aud);
        assert_eq!(stable_info.version, MercureVersion::Stable);

        let stable_header = decode_header(&stable_info.token).unwrap();
        assert_eq!(stable_header.typ.as_deref(), Some("at+jwt"));

        let decoded_stable = decode::<MercureJwtClaims>(
            &stable_info.token,
            &DecodingKey::from_secret(secret.as_bytes()),
            &validation,
        )
        .unwrap();
        assert_eq!(decoded_stable.claims.iss, "Shlink");
        assert_eq!(decoded_stable.claims.aud.as_deref(), Some(expected_aud));
        assert!(decoded_stable.claims.mercure.is_none());
        assert_eq!(
            decoded_stable.claims.authorization_details,
            Some(vec![MercureAuthorizationDetail {
                detail_type: MERCURE_AUTH_DETAIL_TYPE.to_string(),
                actions: vec!["subscribe".to_string()],
                topics: vec![MercureTopicMatch { match_pattern: "*".to_string() }],
            }])
        );
        assert!(decoded_stable.claims.exp - decoded_stable.claims.iat >= 86_399);
    }

    #[derive(Clone, Default)]
    struct CapturedPublish {
        auth_header: Option<String>,
        topic: Option<String>,
        data: Option<String>,
    }

    #[tokio::test]
    async fn publisher_posts_form_with_v1_bearer_jwt_to_mock_hub() {
        let captured = std::sync::Arc::new(Mutex::new(CapturedPublish::default()));
        let app = Router::new()
            .route(
                "/.well-known/mercure",
                post(
                    |State(state): State<std::sync::Arc<Mutex<CapturedPublish>>>,
                     headers: HeaderMap,
                     Form(form): Form<Vec<(String, String)>>| async move {
                        let mut guard = state.lock().await;
                        guard.auth_header = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        for (k, v) in form {
                            if k == "topic" {
                                guard.topic = Some(v);
                            } else if k == "data" {
                                guard.data = Some(v);
                            }
                        }
                        (StatusCode::OK, "urn:uuid:1234")
                    },
                ),
            )
            .with_state(captured.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let cfg = MercureConfig {
            enabled: true,
            public_hub_url: Some("https://public.mercure.test".to_string()),
            internal_hub_url: Some(format!("http://{addr}")),
            jwt_secret: Some("publisher-secret-key".to_string()),
            version: MercureVersion::Stable,
        };

        let publisher = MercurePublisher::new(&cfg).unwrap();
        publisher
            .publish("https://shlink.io/new-visit", &serde_json::json!({"shortCode": "abc"}))
            .await
            .unwrap();

        let guard = captured.lock().await;
        assert_eq!(guard.topic.as_deref(), Some("https://shlink.io/new-visit"));
        let parsed: Value = serde_json::from_str(guard.data.as_deref().unwrap()).unwrap();
        assert_eq!(parsed, serde_json::json!({"shortCode": "abc"}));

        let bearer = guard.auth_header.as_deref().unwrap().strip_prefix("Bearer ").unwrap();
        let header = decode_header(bearer).unwrap();
        assert_eq!(header.typ.as_deref(), Some("at+jwt"));

        let expected_internal_aud = format!("http://{addr}/.well-known/mercure");
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_issuer(&["Shlink"]);
        validation.set_audience(&[expected_internal_aud.as_str()]);
        let decoded = decode::<MercureJwtClaims>(
            bearer,
            &DecodingKey::from_secret(b"publisher-secret-key"),
            &validation,
        )
        .unwrap();
        assert_eq!(decoded.claims.aud.as_deref(), Some(expected_internal_aud.as_str()));
        assert!(decoded.claims.mercure.is_none());
        assert_eq!(
            decoded.claims.authorization_details,
            Some(vec![MercureAuthorizationDetail {
                detail_type: MERCURE_AUTH_DETAIL_TYPE.to_string(),
                actions: vec!["publish".to_string()],
                topics: vec![MercureTopicMatch { match_pattern: "*".to_string() }],
            }])
        );
    }
}
