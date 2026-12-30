use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use shlink_core::{CoreError, ProblemDetails};
use shlink_db::DbError;
use shlink_integrations::IntegrationError;

/// Unified REST error converting `CoreError` / `DbError` / `IntegrationError` into
/// RFC 7807 `application/problem+json` responses.
#[derive(Debug)]
pub struct RestError(pub CoreError);

impl From<CoreError> for RestError {
    fn from(err: CoreError) -> Self {
        Self(err)
    }
}

impl From<DbError> for RestError {
    fn from(err: DbError) -> Self {
        Self(err.into_core_error())
    }
}

impl From<IntegrationError> for RestError {
    fn from(err: IntegrationError) -> Self {
        match err {
            IntegrationError::InvalidInput(msg) | IntegrationError::Qr(msg) => {
                Self(CoreError::InvalidArgument(msg))
            }
            IntegrationError::NotConfigured(_) => Self(CoreError::MercureNotConfigured),
            other => Self(CoreError::Internal(other.to_string())),
        }
    }
}

impl IntoResponse for RestError {
    fn into_response(self) -> Response {
        problem_response(&self.0.to_problem_details())
    }
}

#[must_use]
pub fn problem_response(problem: &ProblemDetails) -> Response {
    let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = serde_json::to_vec(problem).unwrap_or_else(|_| {
        b"{\"type\":\"https://shlink.io/api/error/internal-server-error\",\"title\":\"Internal Server Error\",\"detail\":\"Serialization failure\",\"status\":500}".to_vec()
    });

    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/problem+json")
        .body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
