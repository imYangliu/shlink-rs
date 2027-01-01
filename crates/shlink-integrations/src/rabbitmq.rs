use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use lapin::options::{
    BasicPublishOptions, ExchangeDeclareOptions, QueueBindOptions, QueueDeclareOptions,
};
use lapin::types::FieldTable;
use lapin::{BasicProperties, Channel, Connection, ConnectionProperties, ExchangeKind};
use serde_json::Value;
use shlink_core::config::RabbitMqConfig;
use shlink_core::realtime::RealTimeUpdate;
use tokio::sync::Mutex;

use crate::error::{IntegrationError, IntegrationResult};

const RABBITMQ_TIMEOUT: Duration = Duration::from_secs(3);

fn message_body(payload: &Value) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(payload)
}

/// Async AMQP 0-9-1 publisher built on `lapin`.
#[derive(Debug)]
pub struct RabbitMqPublisher {
    config: RabbitMqConfig,
    amqp_uri: String,
    state: Arc<Mutex<RabbitMqState>>,
}

#[derive(Debug, Default)]
struct RabbitMqState {
    connection: Option<Connection>,
    channel: Option<Channel>,
    declared_topics: HashSet<String>,
}

impl RabbitMqPublisher {
    /// Construct a `RabbitMqPublisher` from `RabbitMqConfig` (lazy AMQP connection).
    pub fn new(config: RabbitMqConfig) -> IntegrationResult<Self> {
        if !config.enabled {
            return Err(IntegrationError::NotConfigured(
                "RabbitMQ integration is disabled".to_string(),
            ));
        }

        let amqp_uri = build_amqp_uri(&config)?;
        Ok(Self { config, amqp_uri, state: Arc::new(Mutex::new(RabbitMqState::default())) })
    }

    /// Construct a `RabbitMqPublisher` and eagerly establish the AMQP connection and channel.
    pub async fn connect(config: RabbitMqConfig) -> IntegrationResult<Self> {
        let publisher = Self::new(config)?;
        {
            let mut guard = publisher.state.lock().await;
            let _ = publisher.ensure_channel(&mut guard).await?;
        }
        Ok(publisher)
    }

    #[must_use]
    pub const fn config(&self) -> &RabbitMqConfig {
        &self.config
    }

    #[must_use]
    pub fn amqp_uri(&self) -> &str {
        &self.amqp_uri
    }

    async fn ensure_channel(&self, state: &mut RabbitMqState) -> IntegrationResult<Channel> {
        let conn_alive = state.connection.as_ref().is_some_and(|c| c.status().connected());
        let chan_alive = state.channel.as_ref().is_some_and(|ch| ch.status().connected());

        if conn_alive
            && chan_alive
            && let Some(ch) = &state.channel
        {
            return Ok(ch.clone());
        }

        state.declared_topics.clear();
        let conn = tokio::time::timeout(
            RABBITMQ_TIMEOUT,
            Connection::connect(&self.amqp_uri, ConnectionProperties::default()),
        )
        .await
        .map_err(|_| {
            IntegrationError::RabbitMq(format!(
                "timed out connecting to RabbitMQ after {}s",
                RABBITMQ_TIMEOUT.as_secs()
            ))
        })?
        .map_err(|e| IntegrationError::RabbitMq(format!("failed to connect to RabbitMQ: {e}")))?;
        let channel = tokio::time::timeout(RABBITMQ_TIMEOUT, conn.create_channel())
            .await
            .map_err(|_| {
                IntegrationError::RabbitMq(format!(
                    "timed out creating RabbitMQ channel after {}s",
                    RABBITMQ_TIMEOUT.as_secs()
                ))
            })?
            .map_err(|e| {
                IntegrationError::RabbitMq(format!("failed to create RabbitMQ channel: {e}"))
            })?;

        tokio::time::timeout(
            RABBITMQ_TIMEOUT,
            channel.confirm_select(lapin::options::ConfirmSelectOptions::default()),
        )
        .await
        .map_err(|_| IntegrationError::RabbitMq("confirm setup timeout".into()))?
        .map_err(|e| IntegrationError::RabbitMq(e.to_string()))?;
        state.connection = Some(conn);
        state.channel = Some(channel.clone());
        Ok(channel)
    }

    async fn ensure_topic_topology(
        channel: &Channel,
        declared: &mut HashSet<String>,
        topic: &str,
    ) -> IntegrationResult<()> {
        if declared.contains(topic) {
            return Ok(());
        }

        tokio::time::timeout(
            RABBITMQ_TIMEOUT,
            channel.exchange_declare(
                topic,
                ExchangeKind::Direct,
                ExchangeDeclareOptions { durable: true, ..Default::default() },
                FieldTable::default(),
            ),
        )
        .await
        .map_err(|_| {
            IntegrationError::RabbitMq(format!("timed out declaring RabbitMQ exchange '{topic}'"))
        })?
        .map_err(|e| {
            IntegrationError::RabbitMq(format!(
                "failed to declare RabbitMQ exchange '{topic}': {e}"
            ))
        })?;

        tokio::time::timeout(
            RABBITMQ_TIMEOUT,
            channel.queue_declare(
                topic,
                QueueDeclareOptions { durable: true, ..Default::default() },
                FieldTable::default(),
            ),
        )
        .await
        .map_err(|_| {
            IntegrationError::RabbitMq(format!("timed out declaring RabbitMQ queue '{topic}'"))
        })?
        .map_err(|e| {
            IntegrationError::RabbitMq(format!("failed to declare RabbitMQ queue '{topic}': {e}"))
        })?;

        tokio::time::timeout(
            RABBITMQ_TIMEOUT,
            channel.queue_bind(
                topic,
                topic,
                "",
                QueueBindOptions::default(),
                FieldTable::default(),
            ),
        )
        .await
        .map_err(|_| {
            IntegrationError::RabbitMq(format!("timed out binding RabbitMQ queue '{topic}'"))
        })?
        .map_err(|e| {
            IntegrationError::RabbitMq(format!("failed to bind RabbitMQ queue '{topic}': {e}"))
        })?;

        declared.insert(topic.to_string());
        Ok(())
    }

    /// Declare durable queue & exchange for `topic` (once per channel lifetime) and publish
    /// the persistent JSON payload directly.
    pub async fn publish(&self, topic: &str, payload: &Value) -> IntegrationResult<()> {
        let body = message_body(payload)?;

        let mut guard = self.state.lock().await;
        let channel = self.ensure_channel(&mut guard).await?;
        Self::ensure_topic_topology(&channel, &mut guard.declared_topics, topic).await?;

        drop(guard);
        let properties = BasicProperties::default()
            .with_delivery_mode(2)
            .with_content_type("application/json".into());

        let confirm = tokio::time::timeout(
            RABBITMQ_TIMEOUT,
            channel.basic_publish(topic, "", BasicPublishOptions::default(), &body, properties),
        )
        .await
        .map_err(|_| {
            IntegrationError::RabbitMq(format!(
                "timed out publishing RabbitMQ message to '{topic}'"
            ))
        })?
        .map_err(|e| {
            IntegrationError::RabbitMq(format!(
                "failed to publish RabbitMQ message to '{topic}': {e}"
            ))
        })?;

        let confirmation = tokio::time::timeout(RABBITMQ_TIMEOUT, confirm)
            .await
            .map_err(|_| {
                IntegrationError::RabbitMq(format!(
                    "timed out waiting for RabbitMQ confirm for '{topic}'"
                ))
            })?
            .map_err(|e| {
                IntegrationError::RabbitMq(format!(
                    "RabbitMQ broker did not confirm message for '{topic}': {e}"
                ))
            })?;

        check_confirmation(&confirmation)
    }

    /// Convenience helper to publish a `RealTimeUpdate`.
    pub async fn publish_update(&self, update: &RealTimeUpdate) -> IntegrationResult<()> {
        self.publish(&update.topic, &update.payload).await
    }
}

/// Build an AMQP 0-9-1 connection URI from `RabbitMqConfig`.
pub fn build_amqp_uri(config: &RabbitMqConfig) -> IntegrationResult<String> {
    let host = config.host.trim();
    if host.is_empty() {
        return Err(IntegrationError::Configuration("RABBITMQ_HOST cannot be empty".to_string()));
    }

    let scheme = if config.use_ssl { "amqps" } else { "amqp" };
    let vhost_raw = if config.vhost.is_empty() { "/" } else { config.vhost.as_str() };
    let encoded_vhost = percent_encode_component(vhost_raw);

    let auth = if config.user.is_empty() && config.password.is_empty() {
        String::new()
    } else {
        let user = percent_encode_component(&config.user);
        let pass = percent_encode_component(&config.password);
        format!("{user}:{pass}@")
    };

    Ok(format!("{scheme}://{auth}{host}:{}/{encoded_vhost}", config.port))
}

fn percent_encode_component(raw: &str) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("v", raw);
    let encoded = serializer.finish();
    encoded.strip_prefix("v=").unwrap_or(&encoded).to_string()
}

fn check_confirmation(result: &lapin::publisher_confirm::Confirmation) -> IntegrationResult<()> {
    if matches!(result, lapin::publisher_confirm::Confirmation::Ack(None)) {
        Ok(())
    } else {
        Err(IntegrationError::RabbitMq("publish not acknowledged".into()))
    }
}

#[test]
fn rejects_unconfirmed_and_negative_acknowledgments() {
    use lapin::publisher_confirm::Confirmation;
    assert!(check_confirmation(&Confirmation::Ack(None)).is_ok());
    assert!(check_confirmation(&Confirmation::Nack(None)).is_err());
    assert!(check_confirmation(&Confirmation::NotRequested).is_err());
}

#[cfg(test)]
mod tests {
    #[test]
    fn publishes_raw_payload() {
        let payload = serde_json::json!({"visit":{"potentialBot":false}});
        assert_eq!(super::message_body(&payload).unwrap(), br#"{"visit":{"potentialBot":false}}"#);
    }
    use super::*;

    #[test]
    fn builds_amqp_uris_for_plain_ssl_and_custom_vhost() {
        let default_cfg = RabbitMqConfig {
            enabled: true,
            host: "rabbit.internal".to_string(),
            port: 5672,
            user: "shlink".to_string(),
            password: "p@ss/word".to_string(),
            vhost: "/".to_string(),
            use_ssl: false,
        };
        assert_eq!(
            build_amqp_uri(&default_cfg).unwrap(),
            "amqp://shlink:p%40ss%2Fword@rabbit.internal:5672/%2F"
        );

        let ssl_cfg = RabbitMqConfig {
            enabled: true,
            host: "mq.example.com".to_string(),
            port: 5671,
            user: String::new(),
            password: String::new(),
            vhost: "shlink-vhost".to_string(),
            use_ssl: true,
        };
        assert_eq!(build_amqp_uri(&ssl_cfg).unwrap(), "amqps://mq.example.com:5671/shlink-vhost");
    }

    #[test]
    fn disabled_config_returns_not_configured() {
        let cfg = RabbitMqConfig::default();
        assert!(matches!(RabbitMqPublisher::new(cfg), Err(IntegrationError::NotConfigured(_))));
    }

    #[tokio::test]
    async fn silent_blackhole_rabbitmq_fails_fast_within_timeout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _accept_guard = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });

        let cfg = RabbitMqConfig {
            enabled: true,
            host: addr.ip().to_string(),
            port: addr.port(),
            user: "guest".to_string(),
            password: "guest".to_string(),
            vhost: "/".to_string(),
            use_ssl: false,
        };
        let started = std::time::Instant::now();
        let res = RabbitMqPublisher::connect(cfg).await;
        let elapsed = started.elapsed();

        assert!(matches!(res, Err(IntegrationError::RabbitMq(_))));
        assert!(elapsed < Duration::from_secs(5), "expected fast-fail under 5s, took {elapsed:?}");
    }

    #[tokio::test]
    #[ignore = "requires a live RabbitMQ broker via RABBITMQ_TEST_HOST"]
    async fn live_rabbitmq_publish_roundtrip() {
        let host = std::env::var("RABBITMQ_TEST_HOST").unwrap_or_else(|_| "127.0.0.1".into());
        let port: u16 =
            std::env::var("RABBITMQ_TEST_PORT").ok().and_then(|s| s.parse().ok()).unwrap_or(5672);
        let user = std::env::var("RABBITMQ_TEST_USER").unwrap_or_else(|_| "guest".into());
        let password = std::env::var("RABBITMQ_TEST_PASSWORD").unwrap_or_else(|_| "guest".into());

        let cfg = RabbitMqConfig {
            enabled: true,
            host,
            port,
            user,
            password,
            vhost: "/".to_string(),
            use_ssl: false,
        };
        let publisher = RabbitMqPublisher::connect(cfg).await.unwrap();
        publisher
            .publish("https://shlink.io/new-visit", &serde_json::json!({"ok": true}))
            .await
            .unwrap();
    }
}
