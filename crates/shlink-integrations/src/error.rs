use shlink_core::CoreError;
use thiserror::Error;

pub type IntegrationResult<T> = Result<T, IntegrationError>;

#[derive(Debug, Error)]
pub enum IntegrationError {
    #[error("configuration error: {0}")]
    Configuration(String),

    #[error("not configured: {0}")]
    NotConfigured(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("http error: {0}")]
    Http(String),

    #[error("redis error: {0}")]
    Redis(String),

    #[error("rabbitmq error: {0}")]
    RabbitMq(String),

    #[error("mercure error: {0}")]
    Mercure(String),

    #[error("matomo error: {0}")]
    Matomo(String),

    #[error("webhook error: {0}")]
    Webhook(String),

    #[error("geoip error: {0}")]
    GeoIp(String),

    #[error("importer error: {0}")]
    Importer(String),

    #[error("qr rendering error: {0}")]
    Qr(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error(transparent)]
    Core(#[from] CoreError),
}
