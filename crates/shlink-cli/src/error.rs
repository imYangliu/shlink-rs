use shlink_core::CoreError;
use shlink_db::DbError;
use shlink_integrations::IntegrationError;
use thiserror::Error;

/// CLI error carrying an explicit process exit code (`0` = success, `1` = runtime/domain failure, `2` = invalid args/input).
#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    InvalidInput(String),

    #[error("{0}")]
    Runtime(String),

    #[error("{0}")]
    Core(#[from] CoreError),

    #[error("{0}")]
    Db(#[from] DbError),

    #[error("{0}")]
    Integration(#[from] IntegrationError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    SerdeJson(#[from] serde_json::Error),

    #[error("CSV error: {0}")]
    Csv(#[from] csv::Error),
}

impl CliError {
    /// Exit code matching SPEC §5 (`1` for runtime/domain failures, `2` for invalid CLI args/input).
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidInput(_)
            | Self::SerdeJson(_)
            | Self::Integration(IntegrationError::InvalidInput(_))
            | Self::Core(
                CoreError::InvalidArgument(_)
                | CoreError::InvalidConfig(_)
                | CoreError::Validation { .. }
                | CoreError::MalformedBody,
            )
            | Self::Db(DbError::Core(
                CoreError::InvalidArgument(_)
                | CoreError::InvalidConfig(_)
                | CoreError::Validation { .. }
                | CoreError::MalformedBody,
            )) => 2,
            _ => 1,
        }
    }
}

/// Extract exit code from an `anyhow::Error` (defaults to `1` for non-`CliError` errors).
#[must_use]
pub fn exit_code_for_error(err: &anyhow::Error) -> i32 {
    err.downcast_ref::<CliError>().map_or(1, CliError::exit_code)
}
