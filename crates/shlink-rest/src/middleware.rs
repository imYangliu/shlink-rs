use axum::extract::{Request, State};
use axum::http::header::{self, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use shlink_core::{CoreError, CorsAllowOrigin, normalize_domain_authority};
use url::Url;

use crate::AppState;
use crate::db_exec::run_db;
use crate::error::RestError;
use crate::extractors::RawQuery;

const HEADER_X_API_KEY: &str = "x-api-key";
const HEADER_X_API_KEY_TITLE: &str = "X-Api-Key";

/// Global CORS middleware matching Shlink's `CrossDomainMiddleware` + `CorsOptions`.
pub async fn cors_middleware(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let origin =
        req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()).map(str::to_string);
    let request_headers = req
        .headers()
        .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let is_options = *req.method() == Method::OPTIONS;

    let allowed_origin = match origin.as_deref() {
        Some(orig) => resolve_allowed_origin(&state, orig).await,
        None => None,
    };

    // Preserve REST and admin OPTIONS responses, even without Origin. Ordinary
    // OPTIONS on a public short URL follows the configured redirect status.
    let is_preflight =
        origin.is_some() && req.headers().contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
    if is_options
        && (is_preflight
            || req
                .uri()
                .path()
                .strip_prefix(&state.config.server.base_path)
                .is_some_and(|path| matches!(path.split('/').nth(1), Some("rest" | "admin"))))
    {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        let headers = resp.headers_mut();
        if let Some(allow_orig) = allowed_origin
            && let Ok(val) = HeaderValue::from_str(&allow_orig)
        {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, val);
            if allow_orig != "*" {
                headers.insert(header::VARY, HeaderValue::from_static("Origin"));
            }
        }
        if origin.is_some() && state.config.cors.allow_credentials {
            headers
                .insert(header::ACCESS_CONTROL_ALLOW_CREDENTIALS, HeaderValue::from_static("true"));
        }
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE"),
        );
        if let Some(req_hdrs) = request_headers
            && let Ok(val) = HeaderValue::from_str(&req_hdrs)
        {
            headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, val);
        } else {
            headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static(""));
        }
        if let Ok(max_age) = HeaderValue::from_str(&state.config.cors.max_age.to_string()) {
            headers.insert(header::ACCESS_CONTROL_MAX_AGE, max_age);
        }
        return resp;
    }

    let mut resp = next.run(req).await;
    if origin.is_some() {
        let headers = resp.headers_mut();
        if let Some(allow_orig) = allowed_origin
            && let Ok(val) = HeaderValue::from_str(&allow_orig)
        {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, val);
            if allow_orig != "*" {
                headers.insert(header::VARY, HeaderValue::from_static("Origin"));
            }
        }
        if state.config.cors.allow_credentials {
            headers
                .insert(header::ACCESS_CONTROL_ALLOW_CREDENTIALS, HeaderValue::from_static("true"));
        }
    }

    resp
}

async fn resolve_allowed_origin(state: &AppState, origin: &str) -> Option<String> {
    match &state.config.cors.allow_origin {
        CorsAllowOrigin::Reflect => Some(origin.to_string()),
        CorsAllowOrigin::Any => Some("*".to_string()),
        CorsAllowOrigin::Origins(allowed) => {
            let trimmed = origin.trim();
            if allowed.iter().any(|a| a.eq_ignore_ascii_case(trimmed)) {
                Some(trimmed.to_string())
            } else {
                None
            }
        }
        CorsAllowOrigin::AuthorityWhitelist => {
            let authority = extract_origin_authority(origin)?;
            let default_dom = state.config.default_domain.trim();
            if !default_dom.is_empty() && authority.eq_ignore_ascii_case(default_dom) {
                return Some(origin.trim().to_string());
            }
            let auth_check = authority.clone();
            if run_db(state.db.clone(), move |db| async move {
                db.domains().exists(&auth_check, None).await
            })
            .await
            .unwrap_or(false)
            {
                return Some(origin.trim().to_string());
            }
            None
        }
    }
}

fn extract_origin_authority(origin: &str) -> Option<String> {
    let trimmed = origin.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = Url::parse(trimmed)
        && let Some(host) = parsed.host_str()
    {
        return Some(match parsed.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        });
    }
    let norm = normalize_domain_authority(trimmed);
    if norm.is_empty() { None } else { Some(norm) }
}

/// Authentication middleware for `/rest/v{1,2,3}/*` routes.
/// Uses `?apiKey=` for `GET /short-urls/shorten` and `X-Api-Key` header for all other routes.
pub async fn auth_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, RestError> {
    if *req.method() == Method::OPTIONS {
        return Ok(next.run(req).await);
    }

    let is_query_auth_route = *req.method() == Method::GET && is_shorten_path(req.uri().path());

    let raw_key = if is_query_auth_route {
        let query = RawQuery::from_query_str(req.uri().query().unwrap_or(""));
        match query.get_non_empty("apiKey") {
            Some(k) => k.to_string(),
            None => {
                return Err(RestError(CoreError::MissingAuthenticationQueryParam {
                    param: "apiKey".to_string(),
                }));
            }
        }
    } else {
        let header_name = HeaderName::from_static(HEADER_X_API_KEY);
        let header_val = req
            .headers()
            .get(&header_name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty());
        match header_val {
            Some(k) => k.to_string(),
            None => {
                return Err(RestError(CoreError::MissingAuthenticationHeader {
                    expected_headers: vec![HEADER_X_API_KEY_TITLE.to_string()],
                }));
            }
        }
    };

    let key_lookup = raw_key;
    let api_key = run_db(state.db.clone(), move |db| async move {
        db.api_keys().find_by_raw_key(&key_lookup).await
    })
    .await?
    .filter(|k| k.is_valid(Utc::now()))
    .ok_or(RestError(CoreError::InvalidApiKey))?;

    req.extensions_mut().insert(api_key);
    Ok(next.run(req).await)
}

fn is_shorten_path(path: &str) -> bool {
    let stripped = path
        .strip_prefix("/rest/v1")
        .or_else(|| path.strip_prefix("/rest/v2"))
        .or_else(|| path.strip_prefix("/rest/v3"))
        .unwrap_or(path);
    stripped == "/short-urls/shorten"
}
