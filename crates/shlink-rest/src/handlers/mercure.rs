use axum::Json;
use axum::extract::State;
use shlink_integrations::{MercureInfo, build_mercure_info};

use crate::AppState;
use crate::error::RestError;
use crate::extractors::AuthenticatedApiKey;

/// `GET /rest/v{1,2,3}/mercure-info`.
pub async fn mercure_info_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
) -> Result<Json<MercureInfo>, RestError> {
    if !api_key.is_admin() {
        return Err(shlink_core::CoreError::MercureNotConfigured.into());
    }
    let info = build_mercure_info(&state.config.mercure)?;
    Ok(Json(info))
}
