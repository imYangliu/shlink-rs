use std::time::Duration;

use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use redis::{AsyncCommands, Script};
use serde_json::Value;
use shlink_core::config::RedisConfig;
use shlink_core::realtime::RealTimeUpdate;
use tokio::sync::OnceCell;
use url::Url;
use uuid::Uuid;

use crate::error::{IntegrationError, IntegrationResult};

const REDIS_TIMEOUT: Duration = Duration::from_secs(2);

const RELEASE_LOCK_LUA: &str = r#"
if redis.call("get", KEYS[1]) == ARGV[1] then
    return redis.call("del", KEYS[1])
else
    return 0
end
"#;

/// Async Redis wrapper providing namespaced caching, distributed locking, and Pub/Sub publishing.
pub struct RedisClient {
    config: RedisConfig,
    connection_urls: Vec<String>,
    manager: OnceCell<ConnectionManager>,
}

impl std::fmt::Debug for RedisClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisClient")
            .field("cache_namespace", &self.config.cache_namespace)
            .field("connection_urls", &self.connection_urls)
            .field("pub_sub_enabled", &self.config.pub_sub_enabled)
            .finish_non_exhaustive()
    }
}

impl RedisClient {
    /// Construct a `RedisClient` from `RedisConfig`, normalizing server URIs without immediately opening a socket.
    pub fn new(config: RedisConfig) -> IntegrationResult<Self> {
        if config.sentinel_service.is_some() {
            return Err(IntegrationError::InvalidInput("Redis Sentinel is unsupported".into()));
        }
        if !config.is_enabled() {
            return Err(IntegrationError::NotConfigured(
                "REDIS_SERVERS is not configured".to_string(),
            ));
        }

        let mut connection_urls = Vec::with_capacity(config.servers.len());
        for raw in &config.servers {
            let normalized =
                normalize_redis_uri(raw, config.user.as_deref(), config.password.as_deref())?;
            connection_urls.push(normalized);
        }

        Ok(Self { config, connection_urls, manager: OnceCell::new() })
    }

    /// Construct a `RedisClient` and eagerly establish the underlying connection manager.
    pub async fn connect(config: RedisConfig) -> IntegrationResult<Self> {
        let client = Self::new(config)?;
        let _ = client.connection().await?;
        Ok(client)
    }

    #[must_use]
    pub const fn config(&self) -> &RedisConfig {
        &self.config
    }

    #[must_use]
    pub fn is_pub_sub_enabled(&self) -> bool {
        self.config.is_pub_sub_active()
    }

    #[must_use]
    pub fn connection_urls(&self) -> &[String] {
        &self.connection_urls
    }

    /// Prefix a key with `CACHE_NAMESPACE` (if non-empty).
    #[must_use]
    pub fn namespaced_key(&self, key: &str) -> String {
        let ns = self.config.cache_namespace.trim();
        if ns.is_empty() { key.to_string() } else { format!("{ns}:{key}") }
    }

    async fn connection(&self) -> IntegrationResult<ConnectionManager> {
        let mgr = self
            .manager
            .get_or_try_init(|| async {
                let mgr_config = ConnectionManagerConfig::new()
                    .set_connection_timeout(REDIS_TIMEOUT)
                    .set_response_timeout(REDIS_TIMEOUT)
                    .set_number_of_retries(1);

                let mut last_err = None;
                for uri in &self.connection_urls {
                    match redis::Client::open(uri.as_str()) {
                        Ok(client) => {
                            match tokio::time::timeout(
                                REDIS_TIMEOUT,
                                ConnectionManager::new_with_config(client, mgr_config.clone()),
                            )
                            .await
                            {
                                Ok(Ok(mgr)) => return Ok(mgr),
                                Ok(Err(e)) => last_err = Some(e.to_string()),
                                Err(_) => {
                                    last_err = Some(format!(
                                        "timed out connecting to Redis after {}s",
                                        REDIS_TIMEOUT.as_secs()
                                    ));
                                }
                            }
                        }
                        Err(e) => last_err = Some(e.to_string()),
                    }
                }
                Err(IntegrationError::Redis(
                    last_err.unwrap_or_else(|| "no Redis servers available".to_string()),
                ))
            })
            .await?;

        Ok(mgr.clone())
    }

    /// Fetch a cached string value by key.
    pub async fn get(&self, key: &str) -> IntegrationResult<Option<String>> {
        let mut conn = self.connection().await?;
        let ns_key = self.namespaced_key(key);
        tokio::time::timeout(REDIS_TIMEOUT, conn.get(&ns_key))
            .await
            .map_err(|_| {
                IntegrationError::Redis(format!(
                    "redis GET '{ns_key}' timed out after {}s",
                    REDIS_TIMEOUT.as_secs()
                ))
            })?
            .map_err(|e| IntegrationError::Redis(format!("redis GET '{ns_key}' failed: {e}")))
    }

    /// Store a string value with a TTL in seconds (`SET ... EX`).
    pub async fn set_ex(&self, key: &str, value: &str, ttl_secs: u64) -> IntegrationResult<()> {
        let mut conn = self.connection().await?;
        let ns_key = self.namespaced_key(key);
        let _: () = tokio::time::timeout(REDIS_TIMEOUT, conn.set_ex(&ns_key, value, ttl_secs))
            .await
            .map_err(|_| {
                IntegrationError::Redis(format!(
                    "redis SETEX '{ns_key}' timed out after {}s",
                    REDIS_TIMEOUT.as_secs()
                ))
            })?
            .map_err(|e| IntegrationError::Redis(format!("redis SETEX '{ns_key}' failed: {e}")))?;
        Ok(())
    }

    /// Delete a cached key, returning `true` if at least one key was removed.
    pub async fn delete(&self, key: &str) -> IntegrationResult<bool> {
        let mut conn = self.connection().await?;
        let ns_key = self.namespaced_key(key);
        let deleted: i64 = tokio::time::timeout(REDIS_TIMEOUT, conn.del(&ns_key))
            .await
            .map_err(|_| {
                IntegrationError::Redis(format!(
                    "redis DEL '{ns_key}' timed out after {}s",
                    REDIS_TIMEOUT.as_secs()
                ))
            })?
            .map_err(|e| IntegrationError::Redis(format!("redis DEL '{ns_key}' failed: {e}")))?;
        Ok(deleted > 0)
    }

    /// Acquire a distributed lock (`SET key token NX PX ttl_ms`).
    /// Returns `Some(token)` if acquired, or `None` if already locked.
    pub async fn acquire_lock(
        &self,
        key: &str,
        ttl: Duration,
    ) -> IntegrationResult<Option<String>> {
        let mut conn = self.connection().await?;
        let ns_key = self.namespaced_key(key);
        let token = Uuid::new_v4().to_string();
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX).max(1);

        let reply: Option<String> = tokio::time::timeout(
            REDIS_TIMEOUT,
            redis::cmd("SET")
                .arg(&ns_key)
                .arg(&token)
                .arg("NX")
                .arg("PX")
                .arg(ttl_ms)
                .query_async(&mut conn),
        )
        .await
        .map_err(|_| {
            IntegrationError::Redis(format!(
                "redis lock acquire '{ns_key}' timed out after {}s",
                REDIS_TIMEOUT.as_secs()
            ))
        })?
        .map_err(|e| {
            IntegrationError::Redis(format!("redis lock acquire '{ns_key}' failed: {e}"))
        })?;

        if reply.is_some() { Ok(Some(token)) } else { Ok(None) }
    }

    /// Release a distributed lock using an atomic Lua compare-and-delete script.
    /// Returns `true` if the lock was held with `token` and deleted, `false` otherwise.
    pub async fn release_lock(&self, key: &str, token: &str) -> IntegrationResult<bool> {
        let mut conn = self.connection().await?;
        let ns_key = self.namespaced_key(key);
        let script = Script::new(RELEASE_LOCK_LUA);
        let deleted: i64 = tokio::time::timeout(
            REDIS_TIMEOUT,
            script.key(&ns_key).arg(token).invoke_async(&mut conn),
        )
        .await
        .map_err(|_| {
            IntegrationError::Redis(format!(
                "redis lock release '{ns_key}' timed out after {}s",
                REDIS_TIMEOUT.as_secs()
            ))
        })?
        .map_err(|e| {
            IntegrationError::Redis(format!("redis lock release '{ns_key}' failed: {e}"))
        })?;
        Ok(deleted > 0)
    }

    /// Publish a JSON payload to a Redis Pub/Sub channel (`topic_url`) when `pub_sub_enabled == true`.
    /// Returns the number of subscribers that received the message (`0` if Pub/Sub is disabled).
    pub async fn publish(&self, topic_url: &str, payload_json: &Value) -> IntegrationResult<u64> {
        if !self.is_pub_sub_enabled() {
            return Ok(0);
        }

        let mut conn = self.connection().await?;
        let serialized = serde_json::to_string(payload_json)?;
        let receivers: u64 =
            tokio::time::timeout(REDIS_TIMEOUT, conn.publish(topic_url, serialized))
                .await
                .map_err(|_| {
                    IntegrationError::Redis(format!(
                        "redis PUBLISH '{topic_url}' timed out after {}s",
                        REDIS_TIMEOUT.as_secs()
                    ))
                })?
                .map_err(|e| {
                    IntegrationError::Redis(format!("redis PUBLISH '{topic_url}' failed: {e}"))
                })?;
        Ok(receivers)
    }

    /// Convenience helper to publish a `RealTimeUpdate`.
    pub async fn publish_update(&self, update: &RealTimeUpdate) -> IntegrationResult<u64> {
        self.publish(&update.topic, &update.payload).await
    }
}

/// Normalize a Redis server specification (`tcp://host:6379`, `host:6379`, `redis://...`, `rediss://...`)
/// and attach optional `user` / `password` if not already present in the URI.
pub fn normalize_redis_uri(
    raw: &str,
    user: Option<&str>,
    password: Option<&str>,
) -> IntegrationResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IntegrationError::Configuration("empty Redis server entry".to_string()));
    }

    let with_scheme = if let Some(rest) = trimmed.strip_prefix("tcp://") {
        format!("redis://{rest}")
    } else if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("redis://{trimmed}")
    };

    let mut parsed = Url::parse(&with_scheme).map_err(|e| {
        IntegrationError::Configuration(format!("invalid Redis URI '{trimmed}': {e}"))
    })?;

    if parsed.port().is_none() && (parsed.scheme() == "redis" || parsed.scheme() == "rediss") {
        let _ = parsed.set_port(Some(6379));
    }

    if parsed.username().is_empty()
        && let Some(u) = user.filter(|u| !u.is_empty())
    {
        parsed.set_username(u).map_err(|()| {
            IntegrationError::Configuration("failed to set Redis username".to_string())
        })?;
    }

    if parsed.password().is_none()
        && let Some(p) = password.filter(|p| !p.is_empty())
    {
        parsed.set_password(Some(p)).map_err(|()| {
            IntegrationError::Configuration("failed to set Redis password".to_string())
        })?;
    }

    Ok(parsed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_redis_uris_with_credentials_and_schemes() {
        assert_eq!(
            normalize_redis_uri("127.0.0.1:6379", None, None).unwrap(),
            "redis://127.0.0.1:6379"
        );
        assert_eq!(
            normalize_redis_uri("tcp://redis-host:6380", Some("alice"), Some("s3cr3t")).unwrap(),
            "redis://alice:s3cr3t@redis-host:6380"
        );
        assert_eq!(
            normalize_redis_uri("rediss://cache.internal", None, Some("pw")).unwrap(),
            "rediss://:pw@cache.internal:6379"
        );
        assert_eq!(
            normalize_redis_uri("redis://existing:pw@host:6379/2", Some("other"), Some("otherpw"))
                .unwrap(),
            "redis://existing:pw@host:6379/2"
        );
    }

    #[test]
    fn namespaced_key_applies_prefix() {
        let cfg = RedisConfig {
            cache_namespace: "Shlink".to_string(),
            servers: vec!["127.0.0.1:6379".to_string()],
            ..RedisConfig::default()
        };
        let client = RedisClient::new(cfg).unwrap();
        assert_eq!(client.namespaced_key("geolite-lock"), "Shlink:geolite-lock");

        let cfg_empty_ns = RedisConfig {
            cache_namespace: String::new(),
            servers: vec!["127.0.0.1:6379".to_string()],
            ..RedisConfig::default()
        };
        let client_empty_ns = RedisClient::new(cfg_empty_ns).unwrap();
        assert_eq!(client_empty_ns.namespaced_key("geolite-lock"), "geolite-lock");
    }

    #[tokio::test]
    async fn publish_is_noop_when_pub_sub_disabled() {
        let cfg = RedisConfig {
            servers: vec!["127.0.0.1:6379".to_string()],
            pub_sub_enabled: false,
            ..RedisConfig::default()
        };
        let client = RedisClient::new(cfg).unwrap();
        assert!(!client.is_pub_sub_enabled());
        let count = client
            .publish("https://shlink.io/new-visit", &serde_json::json!({"ok": true}))
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn silent_blackhole_redis_fails_fast_within_timeout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _accept_guard = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });

        let cfg = RedisConfig {
            servers: vec![format!("redis://{addr}")],
            pub_sub_enabled: true,
            ..RedisConfig::default()
        };
        let started = std::time::Instant::now();
        let res = RedisClient::connect(cfg).await;
        let elapsed = started.elapsed();

        assert!(matches!(res, Err(IntegrationError::Redis(_))));
        assert!(elapsed < Duration::from_secs(4), "expected fast-fail under 4s, took {elapsed:?}");
    }

    #[tokio::test]
    #[ignore = "requires a live Redis server via REDIS_TEST_URL"]
    async fn live_redis_cache_lock_and_pubsub_roundtrip() {
        let url =
            std::env::var("REDIS_TEST_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".into());
        let cfg = RedisConfig {
            cache_namespace: "shlink_test".to_string(),
            servers: vec![url],
            pub_sub_enabled: true,
            ..RedisConfig::default()
        };
        let client = RedisClient::connect(cfg).await.unwrap();

        client.set_ex("hello", "world", 10).await.unwrap();
        assert_eq!(client.get("hello").await.unwrap().as_deref(), Some("world"));
        assert!(client.delete("hello").await.unwrap());
        assert_eq!(client.get("hello").await.unwrap(), None);

        let token = client.acquire_lock("lock1", Duration::from_secs(5)).await.unwrap().unwrap();
        assert!(client.acquire_lock("lock1", Duration::from_secs(5)).await.unwrap().is_none());
        assert!(!client.release_lock("lock1", "wrong-token").await.unwrap());
        assert!(client.release_lock("lock1", &token).await.unwrap());

        let _ = client
            .publish("https://shlink.io/new-visit", &serde_json::json!({"test": 1}))
            .await
            .unwrap();
    }
}

#[test]
fn sentinel_must_not_silently_connect_to_direct_server() {
    assert!(
        RedisClient::new(RedisConfig {
            sentinel_service: Some("master".into()),
            servers: vec!["redis://localhost".into()],
            ..Default::default()
        })
        .is_err()
    );
}
