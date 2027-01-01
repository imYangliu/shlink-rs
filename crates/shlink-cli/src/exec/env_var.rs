use std::env;
use std::fs;
use std::io::Write;
use std::path::Path;

use shlink_core::AppConfig;

use crate::error::CliError;
use crate::io::CliIo;

const KNOWN_ENV_VARS: &[&str] = &[
    "APP_ENV",
    "HOST",
    "PORT",
    "WEB_UI_ENABLED",
    "WEB_UI_DIR",
    "EMBEDDED_WEB_UI_ENABLED",
    "DELETE_SHORT_URL_THRESHOLD",
    "DB_DRIVER",
    "DB_NAME",
    "DB_USER",
    "DB_PASSWORD",
    "DB_HOST",
    "DB_UNIX_SOCKET",
    "DB_PORT",
    "DB_USE_ENCRYPTION",
    "DB_TLS_CA",
    "GEOLITE_LICENSE_KEY",
    "GEOLITE_DB_PATH",
    "GEOLOCATION_STRATEGIES",
    "CACHE_NAMESPACE",
    "REDIS_SERVERS",
    "REDIS_SENTINEL_SERVICE",
    "REDIS_SERVERS_USER",
    "REDIS_SERVERS_PASSWORD",
    "REDIS_PUB_SUB_ENABLED",
    "MERCURE_ENABLED",
    "MERCURE_PUBLIC_HUB_URL",
    "MERCURE_INTERNAL_HUB_URL",
    "MERCURE_JWT_SECRET",
    "MERCURE_VERSION",
    "RABBITMQ_ENABLED",
    "RABBITMQ_HOST",
    "RABBITMQ_PORT",
    "RABBITMQ_USER",
    "RABBITMQ_PASSWORD",
    "RABBITMQ_VHOST",
    "RABBITMQ_USE_SSL",
    "MATOMO_ENABLED",
    "MATOMO_BASE_URL",
    "MATOMO_SITE_ID",
    "MATOMO_API_TOKEN",
    "MATOMO_VISIT_TYPE_DIMENSION_ID",
    "MATOMO_IS_ORPHAN_DIMENSION_ID",
    "MATOMO_VISIT_DOMAIN_DIMENSION_ID",
    "DEFAULT_INVALID_SHORT_URL_REDIRECT",
    "DEFAULT_REGULAR_404_REDIRECT",
    "DEFAULT_BASE_URL_REDIRECT",
    "REDIRECT_STATUS_CODE",
    "REDIRECT_CACHE_LIFETIME",
    "REDIRECT_CACHE_VISIBILITY",
    "BASE_PATH",
    "SHORT_URL_TRAILING_SLASH",
    "TRAILING_SLASH_ENABLED",
    "SHORT_URL_MODE",
    "ANONYMIZE_REMOTE_ADDR",
    "TRACK_ORPHAN_VISITS",
    "DISABLE_TRACK_PARAM",
    "DISABLE_TRACKING",
    "DISABLE_IP_TRACKING",
    "DISABLE_REFERRER_TRACKING",
    "DISABLE_UA_TRACKING",
    "DISABLE_TRACKING_FROM",
    "DEFAULT_SHORT_CODES_LENGTH",
    "IS_HTTPS_ENABLED",
    "DEFAULT_DOMAIN",
    "AUTO_RESOLVE_TITLES",
    "REDIRECT_EXTRA_PATH_MODE",
    "MULTI_SEGMENT_SLUGS_ENABLED",
    "MULTI_SEGMENT_CUSTOM_SLUGS_ENABLED",
    "ROBOTS_ALLOW_ALL_SHORT_URLS",
    "ROBOTS_USER_AGENTS",
    "TIMEZONE",
    "MEMORY_LIMIT",
    "INITIAL_API_KEY",
    "SKIP_INITIAL_GEOLITE_DOWNLOAD",
    "REAL_TIME_UPDATES_TOPICS",
    "CORS_ALLOW_ORIGIN",
    "CORS_ALLOW_CREDENTIALS",
    "CORS_MAX_AGE",
    "TRUSTED_PROXIES",
    "LOGS_FORMAT",
    "WEBHOOKS",
];

pub fn run_read<W: Write>(
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    env_var: Option<String>,
) -> Result<(), CliError> {
    let key = if let Some(k) = env_var.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        k
    } else {
        if !io.is_interactive() {
            return Err(CliError::InvalidInput("Missing required argument <envVar>".to_string()));
        }
        let choices: Vec<String> = KNOWN_ENV_VARS.iter().map(|s| (*s).to_string()).collect();
        let idx = io.prompt_select("Select the env var to read", &choices)?;
        choices[idx].clone()
    };

    if !KNOWN_ENV_VARS.contains(&key.as_str()) {
        return Err(CliError::InvalidInput(format!(
            "{key} is not a valid Shlink environment variable"
        )));
    }

    let value = resolve_env_var_value(&key, config);
    writeln!(io.out, "{value}")?;
    Ok(())
}

#[must_use]
pub fn resolve_env_var_value(key: &str, config: &AppConfig) -> String {
    if let Ok(val) = env::var(key)
        && !val.trim().is_empty()
    {
        return val;
    }

    let file_key = format!("{key}_FILE");
    if let Ok(path_str) = env::var(&file_key) {
        let trimmed = path_str.trim();
        if !trimmed.is_empty() {
            let path = Path::new(trimmed);
            if path.is_file()
                && let Ok(content) = fs::read_to_string(path)
            {
                let clean = content.trim().to_string();
                if !clean.is_empty() {
                    return clean;
                }
            }
        }
    }

    default_from_config(key, config).unwrap_or_else(|| "null".to_string())
}

#[allow(clippy::too_many_lines)]
fn default_from_config(key: &str, cfg: &AppConfig) -> Option<String> {
    match key {
        "APP_ENV" => Some("prod".to_string()),
        "HOST" => Some(cfg.host.clone()),
        "PORT" => Some(cfg.port.to_string()),
        "WEB_UI_ENABLED" | "EMBEDDED_WEB_UI_ENABLED" => {
            Some(cfg.embedded_web_ui_enabled.to_string())
        }
        "WEB_UI_DIR" => cfg.web_ui_dir.clone(),
        "DELETE_SHORT_URL_THRESHOLD" => {
            if cfg.delete_short_urls.check_visits_threshold {
                Some(cfg.delete_short_urls.visits_threshold.to_string())
            } else {
                None
            }
        }
        "DB_DRIVER" => Some(cfg.db.driver.as_str().to_string()),
        "DB_NAME" => Some(cfg.db.name.clone()),
        "DB_USER" => {
            if cfg.db.user.is_empty() {
                None
            } else {
                Some(cfg.db.user.clone())
            }
        }
        "DB_PASSWORD" => {
            if cfg.db.password.is_empty() {
                None
            } else {
                Some(cfg.db.password.clone())
            }
        }
        "DB_HOST" => Some(cfg.db.host.clone()),
        "DB_UNIX_SOCKET" => cfg.db.unix_socket.clone(),
        "DB_PORT" => cfg.db.port.map(|p| p.to_string()),
        "DB_TLS_CA" => cfg.db.tls_ca.clone(),
        "DB_USE_ENCRYPTION" => Some(cfg.db.use_encryption.to_string()),
        "GEOLOCATION_STRATEGIES" => Some(
            cfg.geolite
                .strategies
                .iter()
                .map(shlink_core::config::GeolocationStrategy::as_str)
                .collect::<Vec<_>>()
                .join(","),
        ),
        "GEOLITE_LICENSE_KEY" => cfg.geolite.license_key.clone(),
        "GEOLITE_DB_PATH" => Some(cfg.geolite.db_path.clone()),
        "CACHE_NAMESPACE" => Some(cfg.redis.cache_namespace.clone()),
        "REDIS_SERVERS" => {
            if cfg.redis.servers.is_empty() {
                None
            } else {
                Some(cfg.redis.servers.join(","))
            }
        }
        "REDIS_SENTINEL_SERVICE" => cfg.redis.sentinel_service.clone(),
        "REDIS_SERVERS_USER" => cfg.redis.user.clone(),
        "REDIS_SERVERS_PASSWORD" => cfg.redis.password.clone(),
        "REDIS_PUB_SUB_ENABLED" => Some(cfg.redis.pub_sub_enabled.to_string()),
        "MERCURE_ENABLED" => Some(cfg.mercure.enabled.to_string()),
        "MERCURE_PUBLIC_HUB_URL" => cfg.mercure.public_hub_url.clone(),
        "MERCURE_INTERNAL_HUB_URL" => cfg.mercure.internal_hub_url.clone(),
        "MERCURE_JWT_SECRET" => cfg.mercure.jwt_secret.clone(),
        "MERCURE_VERSION" => Some(cfg.mercure.version.as_str().to_string()),
        "RABBITMQ_ENABLED" => Some(cfg.rabbitmq.enabled.to_string()),
        "RABBITMQ_HOST" => Some(cfg.rabbitmq.host.clone()),
        "RABBITMQ_PORT" => Some(cfg.rabbitmq.port.to_string()),
        "RABBITMQ_USER" => {
            if cfg.rabbitmq.user.is_empty() {
                None
            } else {
                Some(cfg.rabbitmq.user.clone())
            }
        }
        "RABBITMQ_PASSWORD" => {
            if cfg.rabbitmq.password.is_empty() {
                None
            } else {
                Some(cfg.rabbitmq.password.clone())
            }
        }
        "RABBITMQ_VHOST" => Some(cfg.rabbitmq.vhost.clone()),
        "RABBITMQ_USE_SSL" => Some(cfg.rabbitmq.use_ssl.to_string()),
        "MATOMO_ENABLED" => Some(cfg.matomo.enabled.to_string()),
        "MATOMO_BASE_URL" => cfg.matomo.base_url.clone(),
        "MATOMO_SITE_ID" => cfg.matomo.site_id.clone(),
        "MATOMO_API_TOKEN" => cfg.matomo.api_token.clone(),
        "MATOMO_VISIT_TYPE_DIMENSION_ID" => {
            cfg.matomo.visit_type_dimension_id.map(|v| v.to_string())
        }
        "MATOMO_IS_ORPHAN_DIMENSION_ID" => cfg.matomo.is_orphan_dimension_id.map(|v| v.to_string()),
        "MATOMO_VISIT_DOMAIN_DIMENSION_ID" => {
            cfg.matomo.visit_domain_dimension_id.map(|v| v.to_string())
        }
        "DEFAULT_INVALID_SHORT_URL_REDIRECT" => {
            cfg.not_found_redirects.invalid_short_url_redirect.clone()
        }
        "DEFAULT_REGULAR_404_REDIRECT" => cfg.not_found_redirects.regular_404_redirect.clone(),
        "DEFAULT_BASE_URL_REDIRECT" => cfg.not_found_redirects.base_url_redirect.clone(),
        "REDIRECT_STATUS_CODE" => Some(cfg.redirect.status_code.as_u16().to_string()),
        "REDIRECT_CACHE_LIFETIME" => Some(cfg.redirect.cache_lifetime.to_string()),
        "REDIRECT_CACHE_VISIBILITY" => Some(cfg.redirect.cache_visibility.as_str().to_string()),
        "BASE_PATH" => Some(cfg.base_path.clone()),
        "SHORT_URL_TRAILING_SLASH" | "TRAILING_SLASH_ENABLED" => {
            Some(cfg.url_shortener.trailing_slash_enabled.to_string())
        }
        "SHORT_URL_MODE" => Some(cfg.url_shortener.mode.as_str().to_string()),
        "ANONYMIZE_REMOTE_ADDR" => Some(cfg.tracking.anonymize_remote_addr.to_string()),
        "TRACK_ORPHAN_VISITS" => Some(cfg.tracking.track_orphan_visits.to_string()),
        "DISABLE_TRACK_PARAM" => cfg.tracking.disable_track_param.clone(),
        "DISABLE_TRACKING" => Some(cfg.tracking.disable_tracking.to_string()),
        "DISABLE_IP_TRACKING" => Some(cfg.tracking.disable_ip_tracking.to_string()),
        "DISABLE_REFERRER_TRACKING" => Some(cfg.tracking.disable_referrer_tracking.to_string()),
        "DISABLE_UA_TRACKING" => Some(cfg.tracking.disable_ua_tracking.to_string()),
        "DISABLE_TRACKING_FROM" => {
            if cfg.tracking.disable_tracking_from.is_empty() {
                None
            } else {
                Some(cfg.tracking.disable_tracking_from.join(","))
            }
        }
        "DEFAULT_SHORT_CODES_LENGTH" => {
            Some(cfg.url_shortener.default_short_codes_length.to_string())
        }
        "IS_HTTPS_ENABLED" => Some(cfg.is_https_enabled.to_string()),
        "DEFAULT_DOMAIN" => Some(cfg.default_domain.clone()),
        "AUTO_RESOLVE_TITLES" => Some(cfg.url_shortener.auto_resolve_titles.to_string()),
        "REDIRECT_EXTRA_PATH_MODE" => Some(
            match cfg.url_shortener.extra_path_mode {
                shlink_core::ExtraPathMode::Default => "default",
                shlink_core::ExtraPathMode::Append => "append",
                shlink_core::ExtraPathMode::Ignore => "ignore",
            }
            .to_string(),
        ),
        "MULTI_SEGMENT_SLUGS_ENABLED" | "MULTI_SEGMENT_CUSTOM_SLUGS_ENABLED" => {
            Some(cfg.url_shortener.multi_segment_slugs_enabled.to_string())
        }
        "ROBOTS_ALLOW_ALL_SHORT_URLS" => Some(cfg.robots.allow_all_short_urls.to_string()),
        "ROBOTS_USER_AGENTS" => {
            if cfg.robots.user_agents.is_empty() {
                None
            } else {
                Some(cfg.robots.user_agents.join(","))
            }
        }
        "TIMEZONE" => Some(cfg.server.timezone.to_string()),
        "INITIAL_API_KEY" => cfg.initial_api_key.clone(),
        "SKIP_INITIAL_GEOLITE_DOWNLOAD" => Some(cfg.geolite.skip_initial_download.to_string()),
        "REAL_TIME_UPDATES_TOPICS" => Some(
            cfg.real_time_updates
                .enabled_topics
                .iter()
                .map(|t| t.env_name())
                .collect::<Vec<_>>()
                .join(","),
        ),
        "CORS_ALLOW_ORIGIN" => Some(match &cfg.cors.allow_origin {
            shlink_core::CorsAllowOrigin::Reflect => "<origin>".into(),
            shlink_core::CorsAllowOrigin::Any => "*".to_string(),
            shlink_core::CorsAllowOrigin::AuthorityWhitelist => "<AUTHORITY_WHITELIST>".to_string(),
            shlink_core::CorsAllowOrigin::Origins(origins) => origins.join(","),
        }),
        "CORS_ALLOW_CREDENTIALS" => Some(cfg.cors.allow_credentials.to_string()),
        "CORS_MAX_AGE" => Some(cfg.cors.max_age.to_string()),
        "TRUSTED_PROXIES" => {
            if cfg.server.trusted_proxies.is_empty() {
                None
            } else {
                Some(cfg.server.trusted_proxies.join(","))
            }
        }
        "LOGS_FORMAT" => Some(match cfg.server.logs_format {
            shlink_core::LogsFormat::Console => "console".to_string(),
            shlink_core::LogsFormat::Json => "json".to_string(),
        }),
        "MEMORY_LIMIT" => Some("512M".to_string()),
        _ => None,
    }
}
