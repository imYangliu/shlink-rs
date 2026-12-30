use std::sync::Arc;

use serde_json::json;
use shlink_core::config::{AppConfig, RealTimeUpdatesConfig};
use shlink_core::realtime::{RealTimeUpdate, RealTimeUpdatesTopic};
use shlink_core::short_url::{ShortUrlDto, ShortUrlStringifier};
use shlink_core::visit::{OrphanVisitDto, VisitDto, VisitType};
use tracing::{debug, warn};

use crate::matomo::{MatomoClient, MatomoVisitData};
use crate::mercure::MercurePublisher;
use crate::rabbitmq::RabbitMqPublisher;
use crate::redis_client::RedisClient;
use crate::webhooks::{WebhookDispatcher, WebhookEventKind};

/// Visit event payload accepted by `EventDispatcher::dispatch_visit_created`.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum VisitDispatchEvent {
    NonOrphan {
        short_url: ShortUrlDto,
        visit: VisitDto,
        visit_type: VisitType,
        original_ip: Option<String>,
    },
    Orphan {
        visit: OrphanVisitDto,
        original_ip: Option<String>,
    },
}

impl VisitDispatchEvent {
    #[must_use]
    pub fn non_orphan(
        short_url: ShortUrlDto,
        visit: VisitDto,
        visit_type: VisitType,
        original_ip: Option<String>,
    ) -> Self {
        Self::NonOrphan { short_url, visit, visit_type, original_ip }
    }

    #[must_use]
    pub fn orphan(visit: OrphanVisitDto, original_ip: Option<String>) -> Self {
        Self::Orphan { visit, original_ip }
    }
}

/// Unified fan-out dispatcher for Redis Pub/Sub, Mercure, `RabbitMQ`, Matomo, and Webhooks.
/// All downstream delivery errors are logged and never propagated to HTTP redirect/API callers.
#[derive(Debug, Clone)]
pub struct EventDispatcher {
    redis: Option<Arc<RedisClient>>,
    mercure: Option<Arc<MercurePublisher>>,
    rabbitmq: Option<Arc<RabbitMqPublisher>>,
    matomo: Option<Arc<MatomoClient>>,
    webhooks: Option<Arc<WebhookDispatcher>>,
    real_time_updates: RealTimeUpdatesConfig,
}

impl EventDispatcher {
    #[must_use]
    pub fn new(
        redis: Option<Arc<RedisClient>>,
        mercure: Option<Arc<MercurePublisher>>,
        rabbitmq: Option<Arc<RabbitMqPublisher>>,
        matomo: Option<Arc<MatomoClient>>,
        webhooks: Option<Arc<WebhookDispatcher>>,
        real_time_updates: RealTimeUpdatesConfig,
    ) -> Self {
        Self { redis, mercure, rabbitmq, matomo, webhooks, real_time_updates }
    }

    /// Build an `EventDispatcher` from `AppConfig`, logging and skipping any integration
    /// that is disabled or fails initialization.
    #[must_use]
    pub fn from_app_config(config: &AppConfig, redis: Option<Arc<RedisClient>>) -> Self {
        let mercure = if config.mercure.enabled {
            match MercurePublisher::new(&config.mercure) {
                Ok(p) => Some(Arc::new(p)),
                Err(e) => {
                    warn!("Mercure publisher disabled due to config error: {e}");
                    None
                }
            }
        } else {
            None
        };

        let rabbitmq = if config.rabbitmq.enabled {
            match RabbitMqPublisher::new(config.rabbitmq.clone()) {
                Ok(p) => Some(Arc::new(p)),
                Err(e) => {
                    warn!("RabbitMQ publisher disabled due to config error: {e}");
                    None
                }
            }
        } else {
            None
        };

        let stringifier = ShortUrlStringifier::from_config(
            &config.default_domain,
            config.is_https_enabled,
            &config.base_path,
        );
        let matomo = if config.matomo.enabled {
            match MatomoClient::new(config.matomo.clone(), stringifier) {
                Ok(c) => Some(Arc::new(c)),
                Err(e) => {
                    warn!("Matomo client disabled due to config error: {e}");
                    None
                }
            }
        } else {
            None
        };

        let webhooks = if config.webhooks.endpoints.is_empty() {
            None
        } else {
            match WebhookDispatcher::new(config.webhooks.clone()) {
                Ok(w) => Some(Arc::new(w)),
                Err(e) => {
                    warn!("Webhook dispatcher disabled due to init error: {e}");
                    None
                }
            }
        };

        Self::new(redis, mercure, rabbitmq, matomo, webhooks, config.real_time_updates.clone())
    }

    /// Fan out a `ShortUrlCreated` event across enabled real-time channels and webhooks.
    pub async fn dispatch_short_url_created(&self, short_url: &ShortUrlDto) {
        if self.real_time_updates.is_topic_enabled(RealTimeUpdatesTopic::NewShortUrl) {
            let update = RealTimeUpdate::new(
                RealTimeUpdatesTopic::NewShortUrl.topic_url(None),
                json!({ "shortUrl": short_url }),
            );
            self.publish_realtime_updates(&[update]).await;
        }

        if let Some(webhooks) = &self.webhooks {
            let failures = webhooks
                .dispatch(WebhookEventKind::ShortUrlCreated, json!({ "shortUrl": short_url }))
                .await;
            log_webhook_failures(&failures);
        }
    }

    /// Fan out a `VisitCreated` event across enabled real-time channels, Matomo, and webhooks.
    pub async fn dispatch_visit_created(&self, event: VisitDispatchEvent) {
        match event {
            VisitDispatchEvent::NonOrphan { short_url, visit, visit_type, original_ip } => {
                let mut updates = Vec::new();
                if self.real_time_updates.is_topic_enabled(RealTimeUpdatesTopic::NewShortUrlVisit) {
                    updates.push(RealTimeUpdate::new(
                        RealTimeUpdatesTopic::NewShortUrlVisit
                            .topic_url(Some(&short_url.short_code)),
                        json!({ "shortUrl": short_url, "visit": visit }),
                    ));
                }
                if self.real_time_updates.is_topic_enabled(RealTimeUpdatesTopic::NewVisit) {
                    updates.push(RealTimeUpdate::new(
                        RealTimeUpdatesTopic::NewVisit.topic_url(None),
                        json!({ "shortUrl": short_url, "visit": visit }),
                    ));
                }

                let matomo_data = self.matomo.as_ref().map(|_| MatomoVisitData {
                    visit_type,
                    is_orphan: false,
                    short_code: Some(short_url.short_code.clone()),
                    domain: short_url.domain.clone(),
                    short_url_title: short_url.title.clone(),
                    visited_url: visit.visited_url.clone(),
                    user_agent: visit.user_agent.clone(),
                    referer: visit.referer.clone(),
                    date: visit.date,
                    location: visit.visit_location.clone(),
                    ip_address: original_ip,
                });

                let webhook_payload = json!({ "shortUrl": short_url, "visit": visit });

                tokio::join!(
                    self.publish_realtime_updates(&updates),
                    self.send_to_matomo(matomo_data),
                    self.send_webhook(WebhookEventKind::VisitCreated, webhook_payload),
                );
            }
            VisitDispatchEvent::Orphan { visit, original_ip } => {
                let mut updates = Vec::new();
                if self.real_time_updates.is_topic_enabled(RealTimeUpdatesTopic::NewOrphanVisit) {
                    updates.push(RealTimeUpdate::new(
                        RealTimeUpdatesTopic::NewOrphanVisit.topic_url(None),
                        json!({ "visit": visit }),
                    ));
                }

                let matomo_data = self.matomo.as_ref().map(|_| MatomoVisitData {
                    visit_type: visit.visit_type,
                    is_orphan: true,
                    short_code: None,
                    domain: None,
                    short_url_title: None,
                    visited_url: visit.visited_url.clone(),
                    user_agent: visit.user_agent.clone(),
                    referer: visit.referer.clone(),
                    date: visit.date,
                    location: visit.visit_location.clone(),
                    ip_address: original_ip,
                });

                let webhook_payload = json!({ "visit": visit });

                tokio::join!(
                    self.publish_realtime_updates(&updates),
                    self.send_to_matomo(matomo_data),
                    self.send_webhook(WebhookEventKind::OrphanVisitCreated, webhook_payload),
                );
            }
        }
    }

    async fn publish_realtime_updates(&self, updates: &[RealTimeUpdate]) {
        if updates.is_empty() {
            return;
        }

        tokio::join!(
            self.publish_to_redis(updates),
            self.publish_to_mercure(updates),
            self.publish_to_rabbitmq(updates),
        );
    }

    async fn publish_to_redis(&self, updates: &[RealTimeUpdate]) {
        let Some(redis) = &self.redis else {
            return;
        };
        if !redis.is_pub_sub_enabled() {
            return;
        }
        for update in updates {
            if let Err(e) = redis.publish_update(update).await {
                debug!("Error while publishing real-time update to Redis Pub/Sub: {e}");
            }
        }
    }

    async fn publish_to_mercure(&self, updates: &[RealTimeUpdate]) {
        let Some(mercure) = &self.mercure else {
            return;
        };
        for update in updates {
            if let Err(e) = mercure.publish_update(update).await {
                debug!("Error while publishing real-time update to Mercure: {e}");
            }
        }
    }

    async fn publish_to_rabbitmq(&self, updates: &[RealTimeUpdate]) {
        let Some(rabbitmq) = &self.rabbitmq else {
            return;
        };
        for update in updates {
            if let Err(e) = rabbitmq.publish_update(update).await {
                debug!("Error while publishing real-time update to RabbitMQ: {e}");
            }
        }
    }

    async fn send_to_matomo(&self, data: Option<MatomoVisitData>) {
        let (Some(matomo), Some(visit_data)) = (&self.matomo, data) else {
            return;
        };
        if let Err(e) = matomo.track_visit(&visit_data).await {
            warn!("Error while sending visit to Matomo: {e}");
        }
    }

    async fn send_webhook(&self, kind: WebhookEventKind, payload: serde_json::Value) {
        let Some(webhooks) = &self.webhooks else {
            return;
        };
        let failures = webhooks.dispatch(kind, payload).await;
        log_webhook_failures(&failures);
    }
}

fn log_webhook_failures(failures: &[(String, crate::error::IntegrationError)]) {
    for (url, err) in failures {
        warn!("Webhook dispatch to '{url}' failed: {err}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::post;
    use chrono::Utc;
    use shlink_core::config::{MercureConfig, MercureVersion, WebhookConfig, WebhookEndpoint};
    use shlink_core::short_url::ShortUrlMeta;
    use shlink_core::visit::VisitsSummary;
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    type CapturedState = (Arc<Mutex<Vec<String>>>, Arc<Mutex<Vec<String>>>);

    async fn spawn_mock_fanout_server() -> (std::net::SocketAddr, CapturedState) {
        let mercure_topics = Arc::new(Mutex::new(Vec::<String>::new()));
        let webhook_events = Arc::new(Mutex::new(Vec::<String>::new()));
        let state = (mercure_topics, webhook_events);

        let app = Router::new()
            .route(
                "/.well-known/mercure",
                post(
                    |State((m, _)): State<CapturedState>,
                     axum::Form(form): axum::Form<Vec<(String, String)>>| async move {
                        for (k, v) in form {
                            if k == "topic" {
                                m.lock().await.push(v);
                            }
                        }
                        StatusCode::OK
                    },
                ),
            )
            .route(
                "/hook",
                post(|State((_, w)): State<CapturedState>, body: Bytes| async move {
                    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    if let Some(ev) = v.get("event").and_then(|e| e.as_str()) {
                        w.lock().await.push(ev.to_string());
                    }
                    StatusCode::OK
                }),
            )
            .with_state(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (addr, state)
    }

    #[tokio::test]
    async fn dispatcher_respects_enabled_topics_and_fans_out() {
        let (addr, (mercure_topics, webhook_events)) = spawn_mock_fanout_server().await;

        let mercure = Arc::new(
            MercurePublisher::new(&MercureConfig {
                enabled: true,
                public_hub_url: Some(format!("http://{addr}")),
                internal_hub_url: Some(format!("http://{addr}")),
                jwt_secret: Some("secret-key".to_string()),
                version: MercureVersion::Stable,
            })
            .unwrap(),
        );
        let webhooks = Arc::new(
            WebhookDispatcher::new(WebhookConfig {
                endpoints: vec![WebhookEndpoint {
                    url: format!("http://{addr}/hook"),
                    secret: None,
                }],
            })
            .unwrap(),
        );

        let rt_config =
            RealTimeUpdatesConfig { enabled_topics: vec![RealTimeUpdatesTopic::NewShortUrlVisit] };
        let dispatcher =
            EventDispatcher::new(None, Some(mercure), None, None, Some(webhooks), rt_config);

        let short_url = ShortUrlDto {
            short_code: "abc".to_string(),
            short_url: "http://localhost:8080/abc".to_string(),
            long_url: "https://example.com".to_string(),
            date_created: Utc::now(),
            visits_summary: VisitsSummary::empty(),
            tags: vec![],
            meta: ShortUrlMeta::default(),
            domain: None,
            title: None,
            crawlable: false,
            forward_query: true,
            has_redirect_rules: false,
        };
        // NEW_SHORT_URL is disabled in rt_config, so Mercure shouldn't get it, while webhook still fires
        dispatcher.dispatch_short_url_created(&short_url).await;

        let visit = VisitDto {
            referer: String::new(),
            date: Utc::now(),
            user_agent: "UA".to_string(),
            visit_location: None,
            potential_bot: false,
            visited_url: Some("http://localhost:8080/abc".to_string()),
            redirect_url: Some("https://example.com".to_string()),
        };
        dispatcher
            .dispatch_visit_created(VisitDispatchEvent::non_orphan(
                short_url,
                visit,
                VisitType::ValidShortUrl,
                None,
            ))
            .await;

        let topics = mercure_topics.lock().await.clone();
        assert_eq!(topics, vec!["https://shlink.io/new-visit/abc".to_string()]);

        let hooks = webhook_events.lock().await.clone();
        assert_eq!(hooks, vec!["short_url_created".to_string(), "visit_created".to_string()]);
    }

    #[tokio::test]
    async fn dispatcher_fans_out_orphan_visits() {
        let (addr, (mercure_topics, webhook_events)) = spawn_mock_fanout_server().await;
        let mercure = Arc::new(
            MercurePublisher::new(&MercureConfig {
                enabled: true,
                public_hub_url: Some(format!("http://{addr}")),
                internal_hub_url: Some(format!("http://{addr}")),
                jwt_secret: Some("secret-key".to_string()),
                version: MercureVersion::Legacy,
            })
            .unwrap(),
        );
        let webhooks = Arc::new(
            WebhookDispatcher::new(WebhookConfig {
                endpoints: vec![WebhookEndpoint {
                    url: format!("http://{addr}/hook"),
                    secret: None,
                }],
            })
            .unwrap(),
        );

        let dispatcher = EventDispatcher::new(
            None,
            Some(mercure),
            None,
            None,
            Some(webhooks),
            RealTimeUpdatesConfig::default(),
        );

        let orphan = OrphanVisitDto {
            referer: String::new(),
            date: Utc::now(),
            user_agent: "curl/8.0".to_string(),
            visit_location: None,
            potential_bot: false,
            visited_url: Some("http://localhost:8080/missing".to_string()),
            redirect_url: None,
            visit_type: VisitType::InvalidShortUrl,
        };
        dispatcher
            .dispatch_visit_created(VisitDispatchEvent::orphan(orphan, Some("1.2.3.4".to_string())))
            .await;

        assert_eq!(
            mercure_topics.lock().await.clone(),
            vec!["https://shlink.io/new-orphan-visit".to_string()]
        );
        assert_eq!(webhook_events.lock().await.clone(), vec!["orphan_visit_created".to_string()]);
    }
}
