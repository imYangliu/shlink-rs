//! External integrations: Redis, Mercure, `RabbitMQ`, Matomo, Webhooks, `GeoLite2`, URL importers, QR rendering, and title resolution.

pub mod dispatcher;
pub mod error;
pub mod geoip;
pub mod importers;
pub mod matomo;
pub mod mercure;
pub mod qr;
pub mod rabbitmq;
pub mod redis_client;
pub mod title_resolver;
pub mod webhooks;

pub const INTEGRATIONS_VERSION: &str = env!("CARGO_PKG_VERSION");

pub use dispatcher::{EventDispatcher, VisitDispatchEvent};
pub use error::{IntegrationError, IntegrationResult};
pub use geoip::{
    GEOLITE_DOWNLOAD_URL_TEMPLATE, GEOLITE_ERROR_COOLDOWN_DAYS, GEOLITE_MAX_CONSECUTIVE_ERRORS,
    GEOLITE_REFRESH_DAYS, GeoIpReader, GeoLiteDownloader, GeoLiteUpdateDecision,
    evaluate_geolite_update_decision, extract_mmdb_from_tar_gz,
};
pub use importers::{
    LiveShlinkShortUrl, ShlinkRestImportClient, fetch_import_content, import_from_bitly_csv,
    import_from_bitly_json, import_from_csv, import_from_shlink_json, import_from_yourls_csv,
    import_from_yourls_json, parse_import,
};
pub use matomo::{MatomoBatchResult, MatomoClient, MatomoVisitData};
pub use mercure::{
    MERCURE_AUTH_DETAIL_TYPE, MercureAuthorizationDetail, MercureClaim, MercureInfo,
    MercureJwtClaims, MercurePublisher, MercureTopicMatch, build_jwt_claims, build_mercure_info,
    build_mercure_jwt, build_publisher_jwt, build_subscriber_jwt, normalize_mercure_hub_endpoint,
};
pub use qr::{
    QR_DEFAULT_SIZE, QR_MAX_MARGIN, QR_MAX_SIZE, QR_MIN_SIZE, QrCodeFormat, QrCodeOptions,
    QrErrorCorrection, RenderedQrCode, parse_hex_color, render_qr_code,
};
pub use rabbitmq::{RabbitMqPublisher, build_amqp_uri};
pub use redis_client::{RedisClient, normalize_redis_uri};
pub use title_resolver::{
    CHROME_USER_AGENT, MAX_REDIRECTS, TitleResolver, extract_and_clean_title,
};
pub use webhooks::{WebhookDispatcher, WebhookEventKind, WebhookPayload, compute_hmac_signature};
