use shlink_core::CoreError;
use thiserror::Error;

pub type DbResult<T> = Result<T, DbError>;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlx error: {0}")]
    Sqlx(#[from] sqlx::Error),

    #[error("mssql error: {0}")]
    Tiberius(#[from] tiberius::error::Error),

    #[error("connection pool error: {0}")]
    Pool(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid database configuration: {0}")]
    Config(String),

    #[error("serialization error: {0}")]
    SerdeJson(#[from] serde_json::Error),

    #[error("{0}")]
    Core(#[from] CoreError),
}

impl DbError {
    #[must_use]
    pub fn into_core_error(self) -> CoreError {
        match self {
            Self::Core(e) => e,
            other => CoreError::Internal(other.to_string()),
        }
    }
}
