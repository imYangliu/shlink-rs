//! Shlink-compatible REST API (v1/v2/v3), redirect server, and embedded Web UI.

pub mod db_exec;
pub mod error;
pub mod extractors;
pub mod handlers;
pub mod middleware;

use std::path::{Component, Path as StdPath, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::middleware as axum_mw;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, patch};
#[cfg(feature = "embedded-ui")]
use rust_embed::Embed;
use shlink_core::{AppConfig, CoreError, normalize_base_path};
use shlink_db::DatabasePool;
use shlink_integrations::{EventDispatcher, GeoIpReader, RedisClient, TitleResolver};
use tokio::sync::RwLock;
use tower_http::trace::TraceLayer;
use tracing::warn;

use crate::error::RestError;

#[cfg(feature = "embedded-ui")]
#[derive(Embed)]
#[folder = "../../web/dist"]
struct EmbeddedWebUi;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub db: DatabasePool,
    pub dispatcher: Arc<EventDispatcher>,
    pub geoip: Arc<RwLock<Option<GeoIpReader>>>,
    pub title_resolver: Arc<TitleResolver>,
    pub redis: Option<Arc<RedisClient>>,
}

impl AppState {
    /// Construct `AppState` from `AppConfig` and `DatabasePool`, gracefully initializing
    /// external integrations (Redis, `EventDispatcher`, `GeoIpReader`, `TitleResolver`).
    #[must_use]
    pub fn new(config: Arc<AppConfig>, db: DatabasePool) -> Self {
        let redis = if config.redis.is_enabled() {
            match RedisClient::new(config.redis.clone()) {
                Ok(client) => Some(Arc::new(client)),
                Err(e) => {
                    warn!("Redis integration disabled due to init error: {e}");
                    None
                }
            }
        } else {
            None
        };

        let dispatcher = Arc::new(EventDispatcher::from_app_config(&config, redis.clone()));

        let geoip_path = StdPath::new(&config.geolite.db_path);
        let geoip_reader = if geoip_path.exists() {
            match GeoIpReader::from_file(geoip_path) {
                Ok(reader) => Some(reader),
                Err(e) => {
                    warn!("Failed loading GeoIP database from '{}': {e}", geoip_path.display());
                    None
                }
            }
        } else {
            None
        };
        let geoip = Arc::new(RwLock::new(geoip_reader));

        let title_resolver =
            Arc::new(TitleResolver::new().expect("failed to initialize TitleResolver HTTP client"));

        Self { config, db, dispatcher, geoip, title_resolver, redis }
    }

    #[must_use]
    pub fn with_dispatcher(mut self, dispatcher: Arc<EventDispatcher>) -> Self {
        self.dispatcher = dispatcher;
        self
    }

    #[must_use]
    pub fn with_geoip(mut self, geoip: Arc<RwLock<Option<GeoIpReader>>>) -> Self {
        self.geoip = geoip;
        self
    }

    #[must_use]
    pub fn with_title_resolver(mut self, title_resolver: Arc<TitleResolver>) -> Self {
        self.title_resolver = title_resolver;
        self
    }

    #[must_use]
    pub fn with_redis(mut self, redis: Option<Arc<RedisClient>>) -> Self {
        self.redis = redis;
        self
    }
}

/// Build the Axum router with Shlink REST endpoints (v1/v2/v3), public redirect/tracking/QR/robots
/// routes, CORS, `BASE_PATH` nesting, and optional embedded Web UI.
pub fn build_router(state: AppState) -> Router {
    let authed_v_router = Router::new()
        .route(
            "/short-urls",
            get(handlers::short_urls::list_short_urls_handler)
                .post(handlers::short_urls::create_short_url_handler),
        )
        .route("/short-urls/shorten", get(handlers::short_urls::shorten_short_url_handler))
        .route(
            "/short-urls/{*rest}",
            get(handlers::short_urls::short_url_wildcard_get)
                .patch(handlers::short_urls::short_url_wildcard_patch)
                .post(handlers::short_urls::short_url_wildcard_post)
                .delete(handlers::short_urls::short_url_wildcard_delete),
        )
        .route(
            "/tags",
            get(handlers::tags::list_tags_handler)
                .put(handlers::tags::rename_tag_handler)
                .delete(handlers::tags::delete_tags_handler),
        )
        .route("/tags/stats", get(handlers::tags::tags_stats_handler))
        .route("/tags/{tag}/visits", get(handlers::tags::tag_visits_handler))
        .route("/domains", get(handlers::domains::list_domains_handler))
        .route("/domains/redirects", patch(handlers::domains::set_domain_redirects_handler))
        .route("/domains/{domain}/visits", get(handlers::domains::domain_visits_handler))
        .route("/visits", get(handlers::visits::global_visits_handler))
        .route(
            "/visits/orphan",
            get(handlers::visits::orphan_visits_handler)
                .delete(handlers::visits::delete_orphan_visits_handler),
        )
        .route("/visits/non-orphan", get(handlers::visits::non_orphan_visits_handler))
        .route("/mercure-info", get(handlers::mercure::mercure_info_handler))
        .route_layer(axum_mw::from_fn_with_state(state.clone(), middleware::auth_middleware))
        .fallback(rest_not_found_handler)
        .method_not_allowed_fallback(rest_not_found_handler);

    let rest_router = Router::new()
        .route("/health", get(handlers::health::health_handler))
        .route("/v1/health", get(handlers::health::health_handler))
        .route("/v2/health", get(handlers::health::health_handler))
        .route("/v3/health", get(handlers::health::health_handler))
        .nest("/v1", authed_v_router.clone())
        .nest("/v2", authed_v_router.clone())
        .nest("/v3", authed_v_router)
        .fallback(rest_not_found_handler)
        .method_not_allowed_fallback(rest_not_found_handler);

    let mut inner = Router::new().nest("/rest", rest_router);

    if state.config.embedded_web_ui_enabled {
        inner = inner
            .route("/admin", get(serve_web_ui_index))
            .route("/admin/", get(serve_web_ui_index))
            .route("/admin/{*path}", get(serve_web_ui_asset));
    }

    inner = inner
        .route("/robots.txt", get(handlers::public::robots_handler))
        .route("/", any(handlers::public::public_root_handler))
        .fallback(handlers::public::public_catchall_handler);

    let base_path = normalize_base_path(&state.config.server.base_path);
    let root_router =
        if base_path.is_empty() { inner } else { Router::new().nest(&base_path, inner) };

    root_router
        .layer(axum_mw::from_fn_with_state(state.clone(), middleware::cors_middleware))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn rest_not_found_handler() -> RestError {
    RestError(CoreError::RouteNotFound)
}

async fn serve_web_ui_index(State(state): State<AppState>) -> Response {
    serve_web_ui_spa_index(&state).await
}

async fn serve_web_ui_asset(State(state): State<AppState>, Path(path): Path<String>) -> Response {
    let Some(rel) = sanitize_web_ui_rel_path(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if rel.as_os_str().is_empty() {
        return serve_web_ui_spa_index(&state).await;
    }

    if let Some(dir) = configured_web_ui_dir(&state) {
        return serve_web_ui_from_dir(StdPath::new(dir), &rel, &state.config.server.base_path)
            .await;
    }

    #[cfg(feature = "embedded-ui")]
    {
        let key = rel.to_string_lossy().replace('\\', "/");
        if EmbeddedWebUi::get(&key).is_some() {
            return serve_embedded_path(&key, &rel);
        }
        if is_static_asset_request(&rel) {
            return StatusCode::NOT_FOUND.into_response();
        }
        serve_embedded_index(&state)
    }

    #[cfg(not(feature = "embedded-ui"))]
    {
        let _ = &rel;
        web_ui_unconfigured_response()
    }
}

fn configured_web_ui_dir(state: &AppState) -> Option<&str> {
    state.config.web_ui_dir.as_deref().or(state.config.server.web_ui_dir.as_deref())
}

fn sanitize_web_ui_rel_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some(PathBuf::new());
    }
    let mut clean = PathBuf::new();
    for component in StdPath::new(trimmed).components() {
        match component {
            Component::Normal(part) => {
                let name = part.to_string_lossy();
                if name.is_empty() || name.starts_with('.') {
                    return None;
                }
                clean.push(part);
            }
            Component::ParentDir
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return None;
            }
        }
    }
    Some(clean)
}

fn is_static_asset_request(rel: &StdPath) -> bool {
    rel.starts_with("assets") || rel.extension().is_some()
}

async fn serve_web_ui_spa_index(state: &AppState) -> Response {
    if let Some(dir) = configured_web_ui_dir(state) {
        let index_path = StdPath::new(dir).join("index.html");
        return match tokio::fs::read(&index_path).await {
            Ok(bytes) => render_index_html(&bytes, &state.config.server.base_path),
            Err(_) => (
                StatusCode::NOT_FOUND,
                format!("Web UI index.html not found in WEB_UI_DIR '{dir}'."),
            )
                .into_response(),
        };
    }

    #[cfg(feature = "embedded-ui")]
    {
        serve_embedded_index(state)
    }

    #[cfg(not(feature = "embedded-ui"))]
    {
        web_ui_unconfigured_response()
    }
}

async fn serve_web_ui_from_dir(dir: &StdPath, rel: &StdPath, base_path: &str) -> Response {
    let candidate = dir.join(rel);
    if let Ok(meta) = tokio::fs::metadata(&candidate).await
        && meta.is_file()
        && let Ok(bytes) = tokio::fs::read(&candidate).await
    {
        let mime = mime_guess::from_path(rel).first_or_octet_stream();
        let cache_control = if rel.starts_with("assets") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime.as_ref())
            .header(header::CACHE_CONTROL, cache_control)
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    if is_static_asset_request(rel) {
        return StatusCode::NOT_FOUND.into_response();
    }

    match tokio::fs::read(dir.join("index.html")).await {
        Ok(bytes) => render_index_html(&bytes, base_path),
        Err(_) => (
            StatusCode::NOT_FOUND,
            format!("Web UI index.html not found in WEB_UI_DIR '{}'.", dir.display()),
        )
            .into_response(),
    }
}

fn render_index_html(raw: &[u8], base_path: &str) -> Response {
    let base_path = normalize_base_path(base_path);
    let base_href = format!("{base_path}/admin/");
    let html = String::from_utf8_lossy(raw);
    let rendered = if html.contains("<base ") {
        html.into_owned()
    } else {
        html.replacen("<head>", &format!("<head>\n    <base href=\"{base_href}\" />"), 1)
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(rendered))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(not(feature = "embedded-ui"))]
fn web_ui_unconfigured_response() -> Response {
    (
        StatusCode::NOT_FOUND,
        "Web UI is enabled, but no assets are configured. Set WEB_UI_DIR=/path/to/web/dist or compile with --features embedded-ui.",
    )
        .into_response()
}

#[cfg(feature = "embedded-ui")]
fn serve_embedded_index(state: &AppState) -> Response {
    match EmbeddedWebUi::get("index.html") {
        Some(asset) => render_index_html(&asset.data, &state.config.server.base_path),
        None => (
            StatusCode::NOT_FOUND,
            "Embedded Web UI assets not found. Run `pnpm --dir web build` first.",
        )
            .into_response(),
    }
}

#[cfg(feature = "embedded-ui")]
fn serve_embedded_path(path: &str, rel: &StdPath) -> Response {
    match EmbeddedWebUi::get(path) {
        Some(asset) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            let cache_control = if rel.starts_with("assets") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime.as_ref())
                .header(header::CACHE_CONTROL, cache_control)
                .body(Body::from(asset.data))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        None => (
            StatusCode::NOT_FOUND,
            "Embedded Web UI assets not found. Run `pnpm --dir web build` first.",
        )
            .into_response(),
    }
}
