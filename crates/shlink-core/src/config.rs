use std::env;
use std::fmt;
use std::fs;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::crypto::MIN_SHORT_CODE_LENGTH;
use crate::domain::NotFoundRedirects;
use crate::error::CoreError;
use crate::realtime::RealTimeUpdatesTopic;
use crate::short_url::{ShortUrlMode, normalize_base_path};

/// Supported database engines matching upstream Shlink's 5-database matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DbDriver {
    Sqlite,
    Postgres,
    Mysql,
    Maria,
    Mssql,
}

impl DbDriver {
    #[must_use]
    pub const fn default_port(self) -> Option<u16> {
        match self {
            Self::Sqlite => None,
            Self::Postgres => Some(5432),
            Self::Mysql | Self::Maria => Some(3306),
            Self::Mssql => Some(1433),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
            Self::Maria => "maria",
            Self::Mssql => "mssql",
        }
    }
}

impl fmt::Display for DbDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DbDriver {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "sqlite" | "sqlite3" => Ok(Self::Sqlite),
            "postgres" | "postgresql" | "pgsql" => Ok(Self::Postgres),
            "mysql" => Ok(Self::Mysql),
            "maria" | "mariadb" => Ok(Self::Maria),
            "mssql" | "sqlsrv" | "sqlserver" => Ok(Self::Mssql),
            other => Err(CoreError::InvalidConfig(format!(
                "unsupported DB_DRIVER '{other}'; expected one of sqlite, postgres, mysql, maria, mssql"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbConfig {
    pub driver: DbDriver,
    pub host: String,
    pub port: Option<u16>,
    pub user: String,
    pub password: String,
    pub name: String,
    pub unix_socket: Option<String>,
    pub use_encryption: bool,
    #[serde(default)]
    pub tls_ca: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogsFormat {
    #[default]
    Console,
    Json,
}

impl LogsFormat {
    #[must_use]
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "json" => Self::Json,
            _ => Self::Console,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtraPathMode {
    #[default]
    Default,
    Append,
    Ignore,
}

impl ExtraPathMode {
    #[must_use]
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "append" => Self::Append,
            "ignore" => Self::Ignore,
            _ => Self::Default,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RedirectStatus {
    Status301 = 301,
    #[default]
    Status302 = 302,
    Status307 = 307,
    Status308 = 308,
}

impl RedirectStatus {
    #[must_use]
    pub const fn from_u16_lossy(code: u16) -> Self {
        match code {
            301 => Self::Status301,
            307 => Self::Status307,
            308 => Self::Status308,
            _ => Self::Status302,
        }
    }

    #[must_use]
    pub const fn as_u16(self) -> u16 {
        self as u16
    }

    #[must_use]
    pub const fn is_permanent(self) -> bool {
        matches!(self, Self::Status301 | Self::Status308)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RedirectCacheVisibility {
    Public,
    #[default]
    Private,
}

impl RedirectCacheVisibility {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }

    #[must_use]
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "public" => Self::Public,
            _ => Self::Private,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MercureVersion {
    #[default]
    Legacy,
    Stable,
}

impl MercureVersion {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Stable => "stable",
        }
    }

    #[must_use]
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Self::Stable,
            _ => Self::Legacy,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CorsAllowOrigin {
    Reflect,
    #[default]
    Any,
    AuthorityWhitelist,
    Origins(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookEndpoint {
    pub url: String,
    pub secret: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub default_domain: String,
    pub is_https_enabled: bool,
    pub base_path: String,
    pub embedded_web_ui_enabled: bool,
    pub web_ui_dir: Option<String>,
    pub timezone: chrono_tz::Tz,
    pub logs_format: LogsFormat,
    pub trusted_proxies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct UrlShortenerConfig {
    pub default_domain: String,
    pub is_https_enabled: bool,
    pub default_short_codes_length: usize,
    pub mode: ShortUrlMode,
    pub auto_resolve_titles: bool,
    pub multi_segment_slugs_enabled: bool,
    pub trailing_slash_enabled: bool,
    pub extra_path_mode: ExtraPathMode,
}

impl Default for UrlShortenerConfig {
    fn default() -> Self {
        Self {
            default_domain: String::new(),
            is_https_enabled: true,
            default_short_codes_length: 5,
            mode: ShortUrlMode::Strict,
            auto_resolve_titles: true,
            multi_segment_slugs_enabled: false,
            trailing_slash_enabled: false,
            extra_path_mode: ExtraPathMode::Default,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedirectConfig {
    pub status_code: RedirectStatus,
    pub cache_lifetime: u64,
    pub cache_visibility: RedirectCacheVisibility,
}

impl Default for RedirectConfig {
    fn default() -> Self {
        Self {
            status_code: RedirectStatus::Status302,
            cache_lifetime: 30,
            cache_visibility: RedirectCacheVisibility::Private,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct TrackingConfig {
    pub anonymize_remote_addr: bool,
    pub track_orphan_visits: bool,
    pub disable_track_param: Option<String>,
    pub disable_tracking: bool,
    pub disable_ip_tracking: bool,
    pub disable_referrer_tracking: bool,
    pub disable_ua_tracking: bool,
    pub disable_tracking_from: Vec<String>,
}

impl Default for TrackingConfig {
    fn default() -> Self {
        Self {
            anonymize_remote_addr: true,
            track_orphan_visits: true,
            disable_track_param: None,
            disable_tracking: false,
            disable_ip_tracking: false,
            disable_referrer_tracking: false,
            disable_ua_tracking: false,
            disable_tracking_from: Vec::new(),
        }
    }
}

impl TrackingConfig {
    #[must_use]
    pub const fn is_geolocation_relevant(&self) -> bool {
        !self.disable_tracking && !self.disable_ip_tracking
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NotFoundRedirectConfig {
    pub base_url_redirect: Option<String>,
    pub regular_404_redirect: Option<String>,
    pub invalid_short_url_redirect: Option<String>,
}

impl NotFoundRedirectConfig {
    #[must_use]
    pub fn to_redirects(&self) -> NotFoundRedirects {
        NotFoundRedirects {
            base_url_redirect: self.base_url_redirect.clone(),
            regular_404_redirect: self.regular_404_redirect.clone(),
            invalid_short_url_redirect: self.invalid_short_url_redirect.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteShortUrlsConfig {
    pub visits_threshold: u64,
    pub check_visits_threshold: bool,
}

impl Default for DeleteShortUrlsConfig {
    fn default() -> Self {
        Self { visits_threshold: 15, check_visits_threshold: false }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RobotsConfig {
    pub allow_all_short_urls: bool,
    pub user_agents: Vec<String>,
}

impl RobotsConfig {
    #[must_use]
    pub fn effective_user_agents(&self) -> Vec<&str> {
        if self.user_agents.is_empty() {
            vec!["*"]
        } else {
            self.user_agents.iter().map(String::as_str).collect()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorsConfig {
    pub allow_origin: CorsAllowOrigin,
    pub allow_credentials: bool,
    pub max_age: u64,
}

impl Default for CorsConfig {
    fn default() -> Self {
        Self { allow_origin: CorsAllowOrigin::Any, allow_credentials: false, max_age: 3600 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GeolocationStrategy {
    Cloudflare,
    GeoLite2,
}

impl GeolocationStrategy {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Cloudflare => "cloudflare",
            Self::GeoLite2 => "geolite2",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeoLiteConfig {
    pub strategies: Vec<GeolocationStrategy>,
    pub license_key: Option<String>,
    pub skip_initial_download: bool,
    pub db_path: String,
}

impl Default for GeoLiteConfig {
    fn default() -> Self {
        Self {
            strategies: vec![GeolocationStrategy::GeoLite2],
            license_key: None,
            skip_initial_download: false,
            db_path: "data/GeoLite2-City.mmdb".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedisConfig {
    pub cache_namespace: String,
    pub servers: Vec<String>,
    pub sentinel_service: Option<String>,
    pub user: Option<String>,
    pub password: Option<String>,
    pub pub_sub_enabled: bool,
}

impl Default for RedisConfig {
    fn default() -> Self {
        Self {
            cache_namespace: "Shlink".to_string(),
            servers: Vec::new(),
            sentinel_service: None,
            user: None,
            password: None,
            pub_sub_enabled: false,
        }
    }
}

impl RedisConfig {
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        !self.servers.is_empty()
    }

    #[must_use]
    pub fn is_pub_sub_active(&self) -> bool {
        self.is_enabled() && self.pub_sub_enabled
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MercureConfig {
    pub enabled: bool,
    pub public_hub_url: Option<String>,
    pub internal_hub_url: Option<String>,
    pub jwt_secret: Option<String>,
    pub version: MercureVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RabbitMqConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub vhost: String,
    pub use_ssl: bool,
}

impl Default for RabbitMqConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: "127.0.0.1".to_string(),
            port: 5672,
            user: String::new(),
            password: String::new(),
            vhost: "/".to_string(),
            use_ssl: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MatomoConfig {
    pub enabled: bool,
    pub base_url: Option<String>,
    pub site_id: Option<String>,
    pub api_token: Option<String>,
    pub visit_type_dimension_id: Option<u32>,
    pub is_orphan_dimension_id: Option<u32>,
    pub visit_domain_dimension_id: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WebhookConfig {
    pub endpoints: Vec<WebhookEndpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RealTimeUpdatesConfig {
    pub enabled_topics: Vec<RealTimeUpdatesTopic>,
}

impl Default for RealTimeUpdatesConfig {
    fn default() -> Self {
        Self { enabled_topics: RealTimeUpdatesTopic::all().to_vec() }
    }
}

impl RealTimeUpdatesConfig {
    #[must_use]
    pub fn is_topic_enabled(&self, topic: RealTimeUpdatesTopic) -> bool {
        self.enabled_topics.contains(&topic)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub default_domain: String,
    pub is_https_enabled: bool,
    pub base_path: String,
    pub embedded_web_ui_enabled: bool,
    pub web_ui_dir: Option<String>,
    pub default_short_codes_length: usize,
    pub redirect_status_code: u16,
    pub redirect_cache_lifetime: u64,
    pub db: DbConfig,
    pub server: ServerConfig,
    pub url_shortener: UrlShortenerConfig,
    pub redirect: RedirectConfig,
    pub tracking: TrackingConfig,
    pub not_found_redirects: NotFoundRedirectConfig,
    pub delete_short_urls: DeleteShortUrlsConfig,
    pub robots: RobotsConfig,
    pub cors: CorsConfig,
    pub geolite: GeoLiteConfig,
    pub redis: RedisConfig,
    pub mercure: MercureConfig,
    pub rabbitmq: RabbitMqConfig,
    pub matomo: MatomoConfig,
    pub webhooks: WebhookConfig,
    pub real_time_updates: RealTimeUpdatesConfig,
    pub initial_api_key: Option<String>,
}

impl AppConfig {
    /// Load configuration from Shlink-compatible environment variables (with `<KEY>_FILE` secret fallback).
    pub fn from_env() -> Result<Self, CoreError> {
        Self::from_env_with(|key| env::var(key).ok())
    }

    /// Load configuration using a custom environment lookup function (enables deterministic testing).
    #[allow(clippy::too_many_lines)]
    pub fn from_env_with<F>(lookup: F) -> Result<Self, CoreError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let host = resolve_str(&lookup, "HOST").unwrap_or_else(|| "0.0.0.0".to_string());
        let port = resolve_parse(&lookup, "PORT", 8080_u16)?;
        let default_domain =
            resolve_raw(&lookup, "DEFAULT_DOMAIN").unwrap_or_else(|| format!("localhost:{port}"));
        let is_https_enabled = resolve_bool(&lookup, "IS_HTTPS_ENABLED", true);
        let base_path =
            resolve_raw(&lookup, "BASE_PATH").map(|p| normalize_base_path(&p)).unwrap_or_default();
        let web_ui_dir = resolve_str(&lookup, "WEB_UI_DIR");
        let embedded_web_ui_enabled = resolve_bool_aliases(
            &lookup,
            &["WEB_UI_ENABLED", "EMBEDDED_WEB_UI_ENABLED"],
            web_ui_dir.is_some(),
        );
        let zone = resolve_str(&lookup, "TIMEZONE").unwrap_or_else(|| "UTC".to_string());
        let timezone = zone
            .trim()
            .parse()
            .map_err(|_| CoreError::InvalidConfig(format!("invalid TIMEZONE '{zone}'")))?;
        let logs_format = resolve_str(&lookup, "LOGS_FORMAT")
            .map(|s| LogsFormat::from_str_lossy(&s))
            .unwrap_or_default();
        let trusted_proxies = resolve_csv(&lookup, "TRUSTED_PROXIES");

        let default_short_codes_length =
            resolve_parse(&lookup, "DEFAULT_SHORT_CODES_LENGTH", 5_usize)?
                .max(MIN_SHORT_CODE_LENGTH);
        let short_url_mode = match resolve_str(&lookup, "SHORT_URL_MODE")
            .unwrap_or_else(|| "strict".to_string())
            .to_ascii_lowercase()
            .as_str()
        {
            "loose" => ShortUrlMode::Loose,
            _ => ShortUrlMode::Strict,
        };
        let auto_resolve_titles = resolve_bool(&lookup, "AUTO_RESOLVE_TITLES", true);
        let multi_segment_slugs_enabled = resolve_bool_aliases(
            &lookup,
            &["MULTI_SEGMENT_SLUGS_ENABLED", "MULTI_SEGMENT_CUSTOM_SLUGS_ENABLED"],
            false,
        );
        let trailing_slash_enabled = resolve_bool_aliases(
            &lookup,
            &["SHORT_URL_TRAILING_SLASH", "TRAILING_SLASH_ENABLED"],
            false,
        );
        let extra_path_mode = resolve_str(&lookup, "REDIRECT_EXTRA_PATH_MODE")
            .map(|s| ExtraPathMode::from_str_lossy(&s))
            .unwrap_or_default();

        let redirect_status_raw = resolve_parse(&lookup, "REDIRECT_STATUS_CODE", 302_u16)?;
        let redirect_status = RedirectStatus::from_u16_lossy(redirect_status_raw);
        let redirect_cache_lifetime_raw =
            resolve_parse(&lookup, "REDIRECT_CACHE_LIFETIME", 30_u64)?;
        let redirect_cache_lifetime =
            if redirect_cache_lifetime_raw > 0 { redirect_cache_lifetime_raw } else { 30 };
        let redirect_cache_visibility = resolve_str(&lookup, "REDIRECT_CACHE_VISIBILITY")
            .map(|s| RedirectCacheVisibility::from_str_lossy(&s))
            .unwrap_or_default();

        let driver = resolve_str(&lookup, "DB_DRIVER")
            .unwrap_or_else(|| "sqlite".to_string())
            .parse::<DbDriver>()?;
        let db_unix_socket = resolve_str(&lookup, "DB_UNIX_SOCKET");
        let db_host = resolve_str(&lookup, "DB_HOST")
            .or_else(|| db_unix_socket.clone())
            .unwrap_or_else(|| "127.0.0.1".to_string());
        let db_port =
            match resolve_str(&lookup, "DB_PORT") {
                Some(raw) => Some(raw.parse::<u16>().map_err(|e| {
                    CoreError::InvalidConfig(format!("invalid DB_PORT '{raw}': {e}"))
                })?),
                None => driver.default_port(),
            };
        let db_user = resolve_str(&lookup, "DB_USER").unwrap_or_else(|| match driver {
            DbDriver::Postgres => "postgres".to_string(),
            DbDriver::Mysql | DbDriver::Maria => "root".to_string(),
            DbDriver::Mssql => "sa".to_string(),
            DbDriver::Sqlite => String::new(),
        });
        let db_password = resolve_raw(&lookup, "DB_PASSWORD").unwrap_or_default();
        let db_name = resolve_str(&lookup, "DB_NAME").unwrap_or_else(|| match driver {
            DbDriver::Sqlite => "data/shlink.sqlite".to_string(),
            _ => "shlink".to_string(),
        });
        let db_use_encryption = resolve_bool(&lookup, "DB_USE_ENCRYPTION", false);

        let tracking = TrackingConfig {
            anonymize_remote_addr: resolve_bool(&lookup, "ANONYMIZE_REMOTE_ADDR", true),
            track_orphan_visits: resolve_bool(&lookup, "TRACK_ORPHAN_VISITS", true),
            disable_track_param: resolve_str(&lookup, "DISABLE_TRACK_PARAM"),
            disable_tracking: resolve_bool(&lookup, "DISABLE_TRACKING", false),
            disable_ip_tracking: resolve_bool(&lookup, "DISABLE_IP_TRACKING", false),
            disable_referrer_tracking: resolve_bool(&lookup, "DISABLE_REFERRER_TRACKING", false),
            disable_ua_tracking: resolve_bool(&lookup, "DISABLE_UA_TRACKING", false),
            disable_tracking_from: resolve_csv(&lookup, "DISABLE_TRACKING_FROM"),
        };

        let not_found_redirects = NotFoundRedirectConfig {
            base_url_redirect: resolve_str(&lookup, "DEFAULT_BASE_URL_REDIRECT"),
            regular_404_redirect: resolve_str(&lookup, "DEFAULT_REGULAR_404_REDIRECT"),
            invalid_short_url_redirect: resolve_str(&lookup, "DEFAULT_INVALID_SHORT_URL_REDIRECT"),
        };

        let delete_short_urls = match resolve_raw(&lookup, "DELETE_SHORT_URL_THRESHOLD") {
            None => DeleteShortUrlsConfig::default(),
            Some(raw) => {
                let trimmed = raw.trim().to_ascii_lowercase();
                if trimmed.is_empty()
                    || trimmed == "false"
                    || trimmed == "null"
                    || trimmed == "none"
                    || trimmed == "disabled"
                {
                    DeleteShortUrlsConfig { visits_threshold: 15, check_visits_threshold: false }
                } else {
                    let threshold = trimmed.parse::<u64>().map_err(|e| {
                        CoreError::InvalidConfig(format!(
                            "invalid DELETE_SHORT_URL_THRESHOLD '{raw}': {e}"
                        ))
                    })?;
                    DeleteShortUrlsConfig {
                        visits_threshold: threshold,
                        check_visits_threshold: true,
                    }
                }
            }
        };

        let robots = RobotsConfig {
            allow_all_short_urls: resolve_bool(&lookup, "ROBOTS_ALLOW_ALL_SHORT_URLS", false),
            user_agents: resolve_csv(&lookup, "ROBOTS_USER_AGENTS"),
        };

        let cors_allow_origin = match resolve_str(&lookup, "CORS_ALLOW_ORIGIN") {
            None => CorsAllowOrigin::Any,
            Some(raw) => {
                let lower = raw.trim().to_ascii_lowercase();
                if lower == "*" {
                    CorsAllowOrigin::Any
                } else if lower == "<origin>" {
                    CorsAllowOrigin::Reflect
                } else if lower == "<authority_whitelist>" {
                    CorsAllowOrigin::AuthorityWhitelist
                } else {
                    CorsAllowOrigin::Origins(
                        raw.split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect(),
                    )
                }
            }
        };
        let cors = CorsConfig {
            allow_origin: cors_allow_origin,
            allow_credentials: resolve_bool(&lookup, "CORS_ALLOW_CREDENTIALS", false),
            max_age: resolve_parse(&lookup, "CORS_MAX_AGE", 3600_u64)?,
        };

        let names = resolve_csv(&lookup, "GEOLOCATION_STRATEGIES");
        let strategies = if names.is_empty() {
            GeoLiteConfig::default().strategies
        } else {
            names
                .iter()
                .map(|s| match s.as_str() {
                    "geolite2" => Ok(GeolocationStrategy::GeoLite2),
                    "cloudflare" => Ok(GeolocationStrategy::Cloudflare),
                    _ => Err(CoreError::InvalidConfig(format!(
                        "unknown GEOLOCATION_STRATEGIES entry '{s}'"
                    ))),
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        let geolite = GeoLiteConfig {
            strategies,
            license_key: resolve_str(&lookup, "GEOLITE_LICENSE_KEY"),
            skip_initial_download: resolve_bool(&lookup, "SKIP_INITIAL_GEOLITE_DOWNLOAD", false),
            db_path: resolve_str(&lookup, "GEOLITE_DB_PATH")
                .unwrap_or_else(|| "data/GeoLite2-City.mmdb".to_string()),
        };

        let redis = RedisConfig {
            cache_namespace: resolve_str(&lookup, "CACHE_NAMESPACE")
                .unwrap_or_else(|| "Shlink".to_string()),
            servers: resolve_csv(&lookup, "REDIS_SERVERS"),
            sentinel_service: resolve_str(&lookup, "REDIS_SENTINEL_SERVICE"),
            user: resolve_str(&lookup, "REDIS_SERVERS_USER"),
            password: resolve_str(&lookup, "REDIS_SERVERS_PASSWORD"),
            pub_sub_enabled: resolve_bool(&lookup, "REDIS_PUB_SUB_ENABLED", false),
        };

        let mercure_public = resolve_str(&lookup, "MERCURE_PUBLIC_HUB_URL");
        let mercure_internal =
            resolve_str(&lookup, "MERCURE_INTERNAL_HUB_URL").or_else(|| mercure_public.clone());
        let mercure = MercureConfig {
            enabled: resolve_bool(&lookup, "MERCURE_ENABLED", mercure_public.is_some()),
            public_hub_url: mercure_public,
            internal_hub_url: mercure_internal,
            jwt_secret: resolve_str(&lookup, "MERCURE_JWT_SECRET"),
            version: resolve_str(&lookup, "MERCURE_VERSION")
                .map(|v| MercureVersion::from_str_lossy(&v))
                .unwrap_or_default(),
        };

        let rabbitmq = RabbitMqConfig {
            enabled: resolve_bool(&lookup, "RABBITMQ_ENABLED", false),
            host: resolve_str(&lookup, "RABBITMQ_HOST").unwrap_or_else(|| "127.0.0.1".to_string()),
            port: resolve_parse(&lookup, "RABBITMQ_PORT", 5672_u16)?,
            user: resolve_raw(&lookup, "RABBITMQ_USER").unwrap_or_default(),
            password: resolve_raw(&lookup, "RABBITMQ_PASSWORD").unwrap_or_default(),
            vhost: resolve_str(&lookup, "RABBITMQ_VHOST").unwrap_or_else(|| "/".to_string()),
            use_ssl: resolve_bool(&lookup, "RABBITMQ_USE_SSL", false),
        };

        let matomo = MatomoConfig {
            enabled: resolve_bool(&lookup, "MATOMO_ENABLED", false),
            base_url: resolve_str(&lookup, "MATOMO_BASE_URL"),
            site_id: resolve_str(&lookup, "MATOMO_SITE_ID"),
            api_token: resolve_str(&lookup, "MATOMO_API_TOKEN"),
            visit_type_dimension_id: resolve_opt_parse(&lookup, "MATOMO_VISIT_TYPE_DIMENSION_ID")?,
            is_orphan_dimension_id: resolve_opt_parse(&lookup, "MATOMO_IS_ORPHAN_DIMENSION_ID")?,
            visit_domain_dimension_id: resolve_opt_parse(
                &lookup,
                "MATOMO_VISIT_DOMAIN_DIMENSION_ID",
            )?,
        };

        let webhooks = WebhookConfig {
            endpoints: parse_webhooks(resolve_str(&lookup, "WEBHOOKS").as_deref())?,
        };

        let real_time_updates = match resolve_str(&lookup, "REAL_TIME_UPDATES_TOPICS") {
            None => RealTimeUpdatesConfig::default(),
            Some(raw) => {
                let mut topics = Vec::new();
                for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    let topic = RealTimeUpdatesTopic::from_env_name(part).ok_or_else(|| {
                        CoreError::InvalidConfig(format!(
                            "invalid REAL_TIME_UPDATES_TOPICS entry '{part}'"
                        ))
                    })?;
                    if !topics.contains(&topic) {
                        topics.push(topic);
                    }
                }
                RealTimeUpdatesConfig {
                    enabled_topics: if topics.is_empty() {
                        RealTimeUpdatesTopic::all().to_vec()
                    } else {
                        topics
                    },
                }
            }
        };

        let initial_api_key = resolve_str(&lookup, "INITIAL_API_KEY");

        let server = ServerConfig {
            host: host.clone(),
            port,
            default_domain: default_domain.clone(),
            is_https_enabled,
            base_path: base_path.clone(),
            embedded_web_ui_enabled,
            web_ui_dir: web_ui_dir.clone(),
            timezone,
            logs_format,
            trusted_proxies,
        };

        let url_shortener = UrlShortenerConfig {
            default_domain: default_domain.clone(),
            is_https_enabled,
            default_short_codes_length,
            mode: short_url_mode,
            auto_resolve_titles,
            multi_segment_slugs_enabled,
            trailing_slash_enabled,
            extra_path_mode,
        };

        let redirect = RedirectConfig {
            status_code: redirect_status,
            cache_lifetime: redirect_cache_lifetime,
            cache_visibility: redirect_cache_visibility,
        };

        let db = DbConfig {
            driver,
            host: db_host,
            port: db_port,
            user: db_user,
            password: db_password,
            name: db_name,
            unix_socket: db_unix_socket,
            use_encryption: db_use_encryption,
            tls_ca: resolve_str(&lookup, "DB_TLS_CA"),
        };

        Ok(Self {
            host,
            port,
            default_domain,
            is_https_enabled,
            base_path,
            embedded_web_ui_enabled,
            web_ui_dir,
            default_short_codes_length,
            redirect_status_code: redirect_status.as_u16(),
            redirect_cache_lifetime,
            db,
            server,
            url_shortener,
            redirect,
            tracking,
            not_found_redirects,
            delete_short_urls,
            robots,
            cors,
            geolite,
            redis,
            mercure,
            rabbitmq,
            matomo,
            webhooks,
            real_time_updates,
            initial_api_key,
        })
    }
}

/// Resolve an environment variable with `<KEY>_FILE` Docker secret fallback, preserving empty string if explicitly set.
fn resolve_raw<F>(lookup: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(val) = lookup(key) {
        if !val.is_empty() {
            return Some(val);
        }
        if let Some(file_val) = resolve_from_file(lookup, key) {
            return Some(file_val);
        }
        return Some(val);
    }

    resolve_from_file(lookup, key)
}

fn resolve_from_file<F>(lookup: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    let file_key = format!("{key}_FILE");
    let file_path = lookup(&file_key)?;
    let trimmed_path = file_path.trim();
    if trimmed_path.is_empty() {
        return None;
    }
    let path = Path::new(trimmed_path);
    if !path.is_file() {
        return None;
    }
    let content = fs::read_to_string(path).ok()?;
    let trimmed = content.trim().to_string();
    if trimmed.is_empty() { None } else { Some(trimmed) }
}

/// Resolve a trimmed non-empty string env var (returns `None` when unset or whitespace-only).
fn resolve_str<F>(lookup: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    resolve_raw(lookup, key).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn resolve_parse<F, T>(lookup: &F, key: &str, default: T) -> Result<T, CoreError>
where
    F: Fn(&str) -> Option<String>,
    T: FromStr,
    T::Err: fmt::Display,
{
    match resolve_str(lookup, key) {
        Some(raw) => raw
            .parse::<T>()
            .map_err(|e| CoreError::InvalidConfig(format!("invalid {key} '{raw}': {e}"))),
        None => Ok(default),
    }
}

fn resolve_opt_parse<F, T>(lookup: &F, key: &str) -> Result<Option<T>, CoreError>
where
    F: Fn(&str) -> Option<String>,
    T: FromStr,
    T::Err: fmt::Display,
{
    match resolve_str(lookup, key) {
        Some(raw) => raw
            .parse::<T>()
            .map(Some)
            .map_err(|e| CoreError::InvalidConfig(format!("invalid {key} '{raw}': {e}"))),
        None => Ok(None),
    }
}

fn resolve_bool<F>(lookup: &F, key: &str, default: bool) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    match resolve_str(lookup, key) {
        Some(raw) => matches!(raw.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"),
        None => default,
    }
}

fn resolve_bool_aliases<F>(lookup: &F, keys: &[&str], default: bool) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    for key in keys {
        if let Some(raw) = resolve_str(lookup, key) {
            return matches!(raw.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
        }
    }
    default
}

fn resolve_csv<F>(lookup: &F, key: &str) -> Vec<String>
where
    F: Fn(&str) -> Option<String>,
{
    match resolve_str(lookup, key) {
        Some(raw) => {
            raw.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
        }
        None => Vec::new(),
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WebhookEntryJson {
    Url(String),
    Object {
        url: String,
        #[serde(default)]
        secret: Option<String>,
    },
}

fn parse_webhooks(raw: Option<&str>) -> Result<Vec<WebhookEndpoint>, CoreError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };

    if raw.starts_with('[') {
        let entries: Vec<WebhookEntryJson> = serde_json::from_str(raw)
            .map_err(|e| CoreError::InvalidConfig(format!("invalid WEBHOOKS JSON array: {e}")))?;
        return Ok(entries
            .into_iter()
            .filter_map(|entry| match entry {
                WebhookEntryJson::Url(u) => {
                    let trimmed = u.trim().to_string();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(WebhookEndpoint { url: trimmed, secret: None })
                    }
                }
                WebhookEntryJson::Object { url, secret } => {
                    let trimmed = url.trim().to_string();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(WebhookEndpoint {
                            url: trimmed,
                            secret: secret.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
                        })
                    }
                }
            })
            .collect());
    }

    Ok(raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|url| WebhookEndpoint { url: url.to_string(), secret: None })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn map_lookup(entries: Vec<(&str, &str)>) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> =
            entries.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |key: &str| map.get(key).cloned()
    }

    #[test]
    fn contract_defaults_and_explicit_overrides() {
        let cfg = AppConfig::from_env_with(|_| None).unwrap();
        assert!(
            cfg.is_https_enabled
                && cfg.server.is_https_enabled
                && cfg.url_shortener.is_https_enabled
                && UrlShortenerConfig::default().is_https_enabled
        );
        assert_eq!(cfg.server.timezone, chrono_tz::UTC);
        assert_eq!(cfg.geolite.strategies, [GeolocationStrategy::GeoLite2]);
        assert!(!cfg.delete_short_urls.check_visits_threshold);
        for disabled in ["", "false", "null", "none", "disabled"] {
            let cfg = AppConfig::from_env_with(map_lookup(vec![(
                "DELETE_SHORT_URL_THRESHOLD",
                disabled,
            )]))
            .unwrap();
            assert_eq!(cfg.delete_short_urls, DeleteShortUrlsConfig::default());
        }
        let cfg = AppConfig::from_env_with(map_lookup(vec![
            ("DELETE_SHORT_URL_THRESHOLD", "15"),
            ("GEOLOCATION_STRATEGIES", "cloudflare, geolite2"),
            ("TIMEZONE", "Asia/Shanghai"),
        ]))
        .unwrap();
        assert!(cfg.delete_short_urls.check_visits_threshold);
        assert_eq!(cfg.delete_short_urls.visits_threshold, 15);
        assert_eq!(
            cfg.geolite.strategies,
            [GeolocationStrategy::Cloudflare, GeolocationStrategy::GeoLite2]
        );
        assert_eq!(cfg.server.timezone, chrono_tz::Asia::Shanghai);
        for key in ["TIMEZONE", "GEOLOCATION_STRATEGIES", "DELETE_SHORT_URL_THRESHOLD"] {
            assert!(matches!(
                AppConfig::from_env_with(map_lookup(vec![(key, "invalid")])),
                Err(CoreError::InvalidConfig(_))
            ));
        }
    }

    #[test]
    fn parses_all_five_db_drivers() {
        assert_eq!("sqlite".parse::<DbDriver>().unwrap(), DbDriver::Sqlite);
        assert_eq!("postgres".parse::<DbDriver>().unwrap(), DbDriver::Postgres);
        assert_eq!("mysql".parse::<DbDriver>().unwrap(), DbDriver::Mysql);
        assert_eq!("maria".parse::<DbDriver>().unwrap(), DbDriver::Maria);
        assert_eq!("mariadb".parse::<DbDriver>().unwrap(), DbDriver::Maria);
        assert_eq!("mssql".parse::<DbDriver>().unwrap(), DbDriver::Mssql);
        assert!("oracle".parse::<DbDriver>().is_err());
    }

    #[test]
    fn loads_defaults_and_normalizes_values() {
        let cfg = AppConfig::from_env_with(map_lookup(vec![
            ("PORT", "9090"),
            ("BASE_PATH", "sub/path/"),
            ("DEFAULT_SHORT_CODES_LENGTH", "2"),
            ("REDIRECT_STATUS_CODE", "999"),
            ("AUTO_RESOLVE_TITLES", "true"),
            ("MULTI_SEGMENT_CUSTOM_SLUGS_ENABLED", "true"),
            ("TRAILING_SLASH_ENABLED", "true"),
        ]))
        .unwrap();

        assert_eq!(cfg.port, 9090);
        assert_eq!(cfg.default_domain, "localhost:9090");
        assert_eq!(cfg.base_path, "/sub/path");
        assert_eq!(cfg.default_short_codes_length, 4);
        assert_eq!(cfg.redirect_status_code, 302);
        assert!(cfg.url_shortener.auto_resolve_titles);
        assert!(cfg.url_shortener.multi_segment_slugs_enabled);
        assert!(cfg.url_shortener.trailing_slash_enabled);
    }

    #[test]
    fn resolves_key_file_secrets() {
        let dir = std::env::temp_dir().join(format!("shlink_cfg_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let secret_file = dir.join("db_pass.txt");
        fs::write(&secret_file, "super-secret-pass\n").unwrap();

        let file_path = secret_file.to_string_lossy().to_string();
        let cfg = AppConfig::from_env_with(map_lookup(vec![
            ("DB_DRIVER", "postgres"),
            ("DB_PASSWORD_FILE", &file_path),
            ("MERCURE_PUBLIC_HUB_URL", "https://mercure.test/.well-known/mercure"),
            ("WEBHOOKS", r#"[{"url":"https://hook.test/a","secret":"s1"},"https://hook.test/b"]"#),
        ]))
        .unwrap();

        assert_eq!(cfg.db.password, "super-secret-pass");
        assert!(cfg.mercure.enabled);
        assert_eq!(
            cfg.mercure.internal_hub_url.as_deref(),
            Some("https://mercure.test/.well-known/mercure")
        );
        assert_eq!(cfg.webhooks.endpoints.len(), 2);
        assert_eq!(cfg.webhooks.endpoints[0].secret.as_deref(), Some("s1"));
        assert_eq!(cfg.webhooks.endpoints[1].secret, None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_advanced_env_vars_and_aliases() {
        let cfg = AppConfig::from_env_with(map_lookup(vec![
            ("DB_DRIVER", "mysql"),
            ("DB_UNIX_SOCKET", "/var/run/mysqld/mysqld.sock"),
            ("DB_USE_ENCRYPTION", "true"),
            ("DELETE_SHORT_URL_THRESHOLD", ""),
            ("REAL_TIME_UPDATES_TOPICS", "NEW_VISIT,NEW_SHORT_URL"),
            ("CORS_ALLOW_ORIGIN", "<AUTHORITY_WHITELIST>"),
            ("REDIRECT_CACHE_VISIBILITY", "public"),
            ("REDIRECT_EXTRA_PATH_MODE", "append"),
        ]))
        .unwrap();

        assert_eq!(cfg.db.host, "/var/run/mysqld/mysqld.sock");
        assert!(cfg.db.use_encryption);
        assert!(!cfg.delete_short_urls.check_visits_threshold);
        assert_eq!(
            cfg.real_time_updates.enabled_topics,
            vec![RealTimeUpdatesTopic::NewVisit, RealTimeUpdatesTopic::NewShortUrl]
        );
        assert!(cfg.real_time_updates.is_topic_enabled(RealTimeUpdatesTopic::NewVisit));
        assert!(!cfg.real_time_updates.is_topic_enabled(RealTimeUpdatesTopic::NewOrphanVisit));
        assert_eq!(cfg.cors.allow_origin, CorsAllowOrigin::AuthorityWhitelist);
        assert_eq!(cfg.redirect.cache_visibility, RedirectCacheVisibility::Public);
        assert_eq!(cfg.url_shortener.extra_path_mode, ExtraPathMode::Append);
    }

    #[test]
    fn web_ui_is_disabled_by_default_and_respects_dir_and_aliases() {
        let default_cfg = AppConfig::from_env_with(map_lookup(vec![])).unwrap();
        assert!(!default_cfg.embedded_web_ui_enabled);
        assert!(!default_cfg.server.embedded_web_ui_enabled);
        assert_eq!(default_cfg.web_ui_dir, None);
        assert_eq!(default_cfg.server.web_ui_dir, None);

        let dir_cfg =
            AppConfig::from_env_with(map_lookup(vec![("WEB_UI_DIR", "/srv/shlink-web")])).unwrap();
        assert!(dir_cfg.embedded_web_ui_enabled);
        assert!(dir_cfg.server.embedded_web_ui_enabled);
        assert_eq!(dir_cfg.web_ui_dir.as_deref(), Some("/srv/shlink-web"));
        assert_eq!(dir_cfg.server.web_ui_dir.as_deref(), Some("/srv/shlink-web"));

        let dir_disabled_cfg = AppConfig::from_env_with(map_lookup(vec![
            ("WEB_UI_DIR", "/srv/shlink-web"),
            ("WEB_UI_ENABLED", "false"),
        ]))
        .unwrap();
        assert!(!dir_disabled_cfg.embedded_web_ui_enabled);
        assert!(!dir_disabled_cfg.server.embedded_web_ui_enabled);
        assert_eq!(dir_disabled_cfg.web_ui_dir.as_deref(), Some("/srv/shlink-web"));

        let web_enabled_cfg =
            AppConfig::from_env_with(map_lookup(vec![("WEB_UI_ENABLED", "true")])).unwrap();
        assert!(web_enabled_cfg.embedded_web_ui_enabled);

        let legacy_enabled_cfg =
            AppConfig::from_env_with(map_lookup(vec![("EMBEDDED_WEB_UI_ENABLED", "true")]))
                .unwrap();
        assert!(legacy_enabled_cfg.embedded_web_ui_enabled);

        let precedence_cfg = AppConfig::from_env_with(map_lookup(vec![
            ("WEB_UI_ENABLED", "false"),
            ("EMBEDDED_WEB_UI_ENABLED", "true"),
        ]))
        .unwrap();
        assert!(!precedence_cfg.embedded_web_ui_enabled);
    }
}
