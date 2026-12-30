use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::AppState;

#[derive(Serialize)]
struct HealthLinks {
    about: &'static str,
    project: &'static str,
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    links: HealthLinks,
}

/// `GET /rest/health` and `GET /rest/v{1,2,3}/health`.
pub async fn health_handler(State(state): State<AppState>) -> Response {
    let healthy = state.db.ping().await.is_ok();
    let (code, status) =
        if healthy { (StatusCode::OK, "pass") } else { (StatusCode::SERVICE_UNAVAILABLE, "fail") };

    let payload = HealthResponse {
        status,
        version: env!("CARGO_PKG_VERSION"),
        links: HealthLinks {
            about: "https://shlink.io",
            project: "https://github.com/shlinkio/shlink",
        },
    };

    let body = serde_json::to_vec(&payload).unwrap_or_default();
    Response::builder()
        .status(code)
        .header(header::CONTENT_TYPE, "application/health+json")
        .body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
