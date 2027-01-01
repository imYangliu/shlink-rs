use std::fmt::Write as _;
use std::net::IpAddr;

use axum::body::Body;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use shlink_core::config::GeolocationStrategy;
use shlink_core::{
    CoreError, ExtraPathMode, NotFoundType, OrphanVisitDto, RedirectContext, RedirectRuleMatcher,
    RedirectStatus, ShortUrlEntity, ShortUrlIdentifier, ShortUrlStringifier, VisitDto,
    VisitLocationDto, VisitType, Visitor, build_redirect_url, ip_matches_groups,
    normalize_domain_authority, resolve_not_found_redirect_url,
};
use shlink_db::RecordVisitInput;
use shlink_integrations::VisitDispatchEvent;
use shlink_integrations::qr::{
    QR_DEFAULT_SIZE, QrCodeFormat, QrCodeOptions, QrErrorCorrection, render_qr_code,
};
use tracing::warn;

use crate::AppState;
use crate::db_exec::run_db;
use crate::error::RestError;
use crate::extractors::{
    OptionalPeerIp, RawQuery, ShlinkQuery, build_visited_url, extract_client_ip,
    extract_request_authority,
};

/// 1x1 transparent GIF (`image/gif`) matching Shlink's `PixelResponse`.
const TRANSPARENT_PIXEL_GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\xff\xff\x00\x00\x00!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";

const INVALID_SHORT_URL_HTML: &str = r#"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <meta name="robots" content="noindex, nofollow" />
    <meta name="color-scheme" content="light dark" />
    <title>404 — Invalid Link</title>
    <link rel="icon" type="image/svg+xml" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='7' fill='%2309090b'/%3E%3Cpath d='M10.5 21.5L21.5 10.5' stroke='%23fafafa' stroke-width='2.6' stroke-linecap='round'/%3E%3C/svg%3E" />
    <style>
      :root {
        --bg: #fafafa;
        --fg: #09090b;
        --muted: #71717a;
        --border: #e4e4e7;
        color-scheme: light dark;
      }
      @media (prefers-color-scheme: dark) {
        :root {
          --bg: #000000;
          --fg: #ededed;
          --muted: #a1a1aa;
          --border: #27272a;
        }
      }
      *, *::before, *::after { box-sizing: border-box; }
      html, body { margin: 0; height: 100%; }
      body {
        background: var(--bg);
        color: var(--fg);
        font-family: "Geist", "Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
        -webkit-font-smoothing: antialiased;
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 24px;
      }
      main {
        display: flex;
        align-items: center;
        justify-content: center;
        gap: 20px;
        max-width: 560px;
      }
      .code {
        margin: 0;
        font-size: 24px;
        font-weight: 600;
        letter-spacing: -0.03em;
        line-height: 1;
        font-variant-numeric: tabular-nums;
      }
      .divider {
        width: 1px;
        height: 42px;
        background: var(--border);
        flex-shrink: 0;
      }
      .message h1 {
        margin: 0;
        font-size: 14px;
        font-weight: 500;
        line-height: 1.5;
        color: var(--fg);
      }
      .message p {
        margin: 2px 0 0;
        font-size: 13px;
        line-height: 1.5;
        color: var(--muted);
      }
      @media (max-width: 520px) {
        main {
          flex-direction: column;
          text-align: center;
          gap: 14px;
        }
        .divider {
          width: 40px;
          height: 1px;
        }
      }
    </style>
  </head>
  <body>
    <main>
      <p class="code">404</p>
      <span class="divider" aria-hidden="true"></span>
      <div class="message">
        <h1>This short link does not exist or is no longer active.</h1>
        <p>Check that the URL was copied completely without extra punctuation.</p>
      </div>
    </main>
  </body>
</html>
"#;

const REGULAR_404_HTML: &str = r#"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <meta name="robots" content="noindex, nofollow" />
    <meta name="color-scheme" content="light dark" />
    <title>404 — Not Found</title>
    <link rel="icon" type="image/svg+xml" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='7' fill='%2309090b'/%3E%3Cpath d='M10.5 21.5L21.5 10.5' stroke='%23fafafa' stroke-width='2.6' stroke-linecap='round'/%3E%3C/svg%3E" />
    <style>
      :root {
        --bg: #fafafa;
        --fg: #09090b;
        --muted: #71717a;
        --border: #e4e4e7;
        color-scheme: light dark;
      }
      @media (prefers-color-scheme: dark) {
        :root {
          --bg: #000000;
          --fg: #ededed;
          --muted: #a1a1aa;
          --border: #27272a;
        }
      }
      *, *::before, *::after { box-sizing: border-box; }
      html, body { margin: 0; height: 100%; }
      body {
        background: var(--bg);
        color: var(--fg);
        font-family: "Geist", "Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
        -webkit-font-smoothing: antialiased;
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 24px;
      }
      main {
        display: flex;
        align-items: center;
        justify-content: center;
        gap: 20px;
        max-width: 560px;
      }
      .code {
        margin: 0;
        font-size: 24px;
        font-weight: 600;
        letter-spacing: -0.03em;
        line-height: 1;
        font-variant-numeric: tabular-nums;
      }
      .divider {
        width: 1px;
        height: 42px;
        background: var(--border);
        flex-shrink: 0;
      }
      .message h1 {
        margin: 0;
        font-size: 14px;
        font-weight: 500;
        line-height: 1.5;
        color: var(--fg);
      }
      .message p {
        margin: 2px 0 0;
        font-size: 13px;
        line-height: 1.5;
        color: var(--muted);
      }
      @media (max-width: 520px) {
        main {
          flex-direction: column;
          text-align: center;
          gap: 14px;
        }
        .divider {
          width: 40px;
          height: 1px;
        }
      }
    </style>
  </head>
  <body>
    <main>
      <p class="code">404</p>
      <span class="divider" aria-hidden="true"></span>
      <div class="message">
        <h1>This page could not be found.</h1>
        <p>The requested resource does not exist at this address.</p>
      </div>
    </main>
  </body>
</html>
"#;

fn build_not_found_html_response(method: &Method, not_found_type: NotFoundType) -> Response {
    let html = match not_found_type {
        NotFoundType::InvalidShortUrl => INVALID_SHORT_URL_HTML,
        NotFoundType::Regular404 | NotFoundType::BaseUrl => REGULAR_404_HTML,
    };
    let body = if *method == Method::HEAD { Body::empty() } else { Body::from(html) };
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// `GET /robots.txt`
pub async fn robots_handler(State(state): State<AppState>) -> Result<Response, RestError> {
    let mut out = String::from(
        "# For more information about the robots.txt standard, see:\n# https://www.robotstxt.org/orig.html\n\n",
    );

    for ua in state.config.robots.effective_user_agents() {
        let _ = writeln!(out, "User-agent: {ua}");
    }

    if state.config.robots.allow_all_short_urls {
        out.push_str("Disallow: /rest/");
    } else {
        let codes = run_db(state.db.clone(), |db| async move {
            db.short_urls().list_crawlable_short_codes().await
        })
        .await?;
        for code in codes {
            let _ = writeln!(out, "Allow: /{code}");
        }
        out.push_str("Disallow: /");
    }

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(out))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()))
}

fn allows_method(state: &AppState, method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
        || matches!(
            state.config.redirect.status_code,
            RedirectStatus::Status307 | RedirectStatus::Status308
        )
}

/// Base URL handler inside `base_path`.
pub async fn public_root_handler(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    OriginalUri(orig_uri): OriginalUri,
    OptionalPeerIp(peer_addr): OptionalPeerIp,
    ShlinkQuery(query): ShlinkQuery,
) -> Response {
    if !allows_method(&state, &method) {
        return (StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed").into_response();
    }
    let mut headers = headers;
    if !crate::extractors::trust_peer(peer_addr, &state.config.server.trusted_proxies) {
        for name in ["forwarded", "x-forwarded-host", "x-forwarded-proto"] {
            headers.remove(name);
        }
    }

    handle_not_found(&state, &method, &headers, &orig_uri, peer_addr, &query, NotFoundType::BaseUrl)
        .await
}

/// Fallback dispatcher for `/{shortCode}/track`, `/{shortCode}/qr-code`,
/// `/{shortCode}`, extra-path redirects, and 404/invalid-short-url redirects.
pub async fn public_catchall_handler(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    OriginalUri(orig_uri): OriginalUri,
    OptionalPeerIp(peer_addr): OptionalPeerIp,
    uri: Uri,
    ShlinkQuery(query): ShlinkQuery,
) -> Response {
    if !allows_method(&state, &method) {
        return (StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed").into_response();
    }
    let mut headers = headers;
    if !crate::extractors::trust_peer(peer_addr, &state.config.server.trusted_proxies) {
        for name in ["forwarded", "x-forwarded-host", "x-forwarded-proto"] {
            headers.remove(name);
        }
    }

    let decoded = urlencoding::decode(uri.path())
        .map_or_else(|_| uri.path().to_string(), std::borrow::Cow::into_owned);
    let trimmed = decoded.trim_start_matches('/');

    if trimmed.is_empty() {
        return handle_not_found(
            &state,
            &method,
            &headers,
            &orig_uri,
            peer_addr,
            &query,
            NotFoundType::BaseUrl,
        )
        .await;
    }

    if !matches!(method, Method::GET | Method::HEAD)
        && (trimmed.ends_with("/track") || trimmed.ends_with("/qr-code") || trimmed == "robots.txt")
    {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if let Some(code_raw) = trimmed.strip_suffix("/track") {
        return handle_pixel(&state, &method, &headers, &orig_uri, peer_addr, code_raw, &query)
            .await;
    }

    if let Some(code_raw) = trimmed.strip_suffix("/qr-code") {
        return handle_qr_code(&state, &headers, code_raw, &query).await;
    }

    handle_redirect_or_not_found(&state, &method, &headers, &orig_uri, peer_addr, trimmed, &query)
        .await
}

async fn handle_pixel(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    orig_uri: &axum::http::Uri,
    peer_addr: Option<IpAddr>,
    code_raw: &str,
    query: &RawQuery,
) -> Response {
    let short_code =
        normalize_candidate_slug(code_raw, state.config.url_shortener.trailing_slash_enabled);
    if !short_code.is_empty()
        && (state.config.url_shortener.multi_segment_slugs_enabled || !short_code.contains('/'))
    {
        let authority = normalize_domain_authority(&extract_request_authority(
            headers,
            &state.config.default_domain,
        ));
        let identifier =
            ShortUrlIdentifier::new(short_code, (!authority.is_empty()).then_some(authority));
        let mode = state.config.url_shortener.mode;
        if let Ok(Some(entity)) = run_db(state.db.clone(), move |db| async move {
            db.short_urls().find_one_with_domain_fallback(&identifier, mode).await
        })
        .await
            && entity.is_enabled(Utc::now())
        {
            let _ = track_short_url_visit(
                state, method, headers, orig_uri, peer_addr, query, &entity, None,
            )
            .await;
        }
    }

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/gif")
        .header(header::CACHE_CONTROL, "no-cache, no-store, must-revalidate")
        .body(Body::from(TRANSPARENT_PIXEL_GIF))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

static QR_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
async fn handle_qr_code(
    state: &AppState,
    headers: &HeaderMap,
    code_raw: &str,
    query: &RawQuery,
) -> Response {
    let short_code =
        normalize_candidate_slug(code_raw, state.config.url_shortener.trailing_slash_enabled);
    if short_code.is_empty()
        || (!state.config.url_shortener.multi_segment_slugs_enabled && short_code.contains('/'))
    {
        return RestError(CoreError::ShortUrlNotFound { short_code, domain: None }).into_response();
    }

    let authority = normalize_domain_authority(&extract_request_authority(
        headers,
        &state.config.default_domain,
    ));
    let identifier = ShortUrlIdentifier::new(
        short_code.clone(),
        (!authority.is_empty()).then_some(authority.clone()),
    );

    let mode = state.config.url_shortener.mode;
    let id_lookup = identifier.clone();
    let entity = match run_db(state.db.clone(), move |db| async move {
        db.short_urls().find_one_with_domain_fallback(&id_lookup, mode).await
    })
    .await
    {
        Ok(Some(e)) => e,
        Ok(None) => {
            return RestError(CoreError::ShortUrlNotFound {
                short_code,
                domain: (!authority.is_empty()).then_some(authority),
            })
            .into_response();
        }
        Err(e) => return RestError::from(e).into_response(),
    };

    let options = match parse_qr_options(query) {
        Ok(opts) => opts,
        Err(err) => return err.into_response(),
    };

    let stringifier = ShortUrlStringifier::from_config(
        &state.config.default_domain,
        state.config.is_https_enabled,
        &state.config.base_path,
    );
    let short_url = entity.to_dto(&stringifier).short_url;

    let Ok(slot) = QR_SLOTS.try_acquire() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(result) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        render_qr_code(&short_url, &options)
    })
    .await
    else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    match result {
        Ok(rendered) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, rendered.content_type)
            .body(Body::from(rendered.bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(e) => RestError::from(e).into_response(),
    }
}

fn parse_qr_options(query: &RawQuery) -> Result<QrCodeOptions, RestError> {
    let mut errors = Vec::new();
    let size = match query.get_u32("size") {
        Ok(v) => v.unwrap_or(QR_DEFAULT_SIZE),
        Err(e) => {
            errors.push(("size".to_string(), e));
            QR_DEFAULT_SIZE
        }
    };
    let margin = match query.get_u32("margin") {
        Ok(v) => v.unwrap_or(0),
        Err(e) => {
            errors.push(("margin".to_string(), e));
            0
        }
    };
    let format = match query.get_non_empty("format") {
        None => QrCodeFormat::Png,
        Some(raw) => {
            if let Some(f) = QrCodeFormat::from_str_opt(raw) {
                f
            } else {
                errors.push(("format".to_string(), format!("invalid QR format '{raw}'")));
                QrCodeFormat::Png
            }
        }
    };
    let error_correction = match query.get_non_empty("errorCorrection") {
        None => QrErrorCorrection::L,
        Some(raw) => {
            if let Some(ec) = QrErrorCorrection::from_str_opt(raw) {
                ec
            } else {
                errors.push((
                    "errorCorrection".to_string(),
                    format!("invalid errorCorrection '{raw}'"),
                ));
                QrErrorCorrection::L
            }
        }
    };
    let round_block_size = query.get_bool_tolerant("roundBlockSize", true);
    let color = query.get_non_empty("color").unwrap_or("#000000").to_string();
    let bg_color = query.get_non_empty("bgColor").unwrap_or("#ffffff").to_string();

    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    Ok(QrCodeOptions { size, margin, format, error_correction, round_block_size, color, bg_color })
}

#[allow(clippy::too_many_lines)]
async fn handle_redirect_or_not_found(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    orig_uri: &axum::http::Uri,
    peer_addr: Option<IpAddr>,
    raw_rest: &str,
    query: &RawQuery,
) -> Response {
    let trailing_slash_enabled = state.config.url_shortener.trailing_slash_enabled;
    let multi_segment = state.config.url_shortener.multi_segment_slugs_enabled;
    let has_trailing_slash = raw_rest.ends_with('/') && !raw_rest.is_empty();

    let clean_path = if trailing_slash_enabled { raw_rest.trim_end_matches('/') } else { raw_rest };

    if clean_path.is_empty() {
        return handle_not_found(
            state,
            method,
            headers,
            orig_uri,
            peer_addr,
            query,
            NotFoundType::BaseUrl,
        )
        .await;
    }

    let authority = normalize_domain_authority(&extract_request_authority(
        headers,
        &state.config.default_domain,
    ));
    let domain_opt = (!authority.is_empty()).then_some(authority.clone());

    let now = Utc::now();

    // 1. Direct lookup if trailing slash policy allows and segment count is allowed
    let direct_allowed = (!has_trailing_slash || trailing_slash_enabled)
        && (multi_segment || !clean_path.contains('/'));
    if direct_allowed {
        let identifier = ShortUrlIdentifier::new(clean_path, domain_opt.clone());
        let mode = state.config.url_shortener.mode;
        let lookup = run_db(state.db.clone(), move |db| async move {
            db.short_urls().find_one_with_domain_fallback(&identifier, mode).await
        })
        .await;
        let Ok(lookup) = lookup else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
        if let Some(entity) = lookup
            && entity.is_enabled(now)
        {
            return execute_short_url_redirect(
                state,
                method,
                headers,
                orig_uri,
                peer_addr,
                query,
                &entity,
                None,
                NotFoundType::InvalidShortUrl,
            )
            .await;
        }
    }

    // 2. Classify NotFoundType
    let not_found_type = if multi_segment || (!clean_path.contains('/') && !has_trailing_slash) {
        NotFoundType::InvalidShortUrl
    } else {
        NotFoundType::Regular404
    };

    // 3. ExtraPathRedirectMiddleware
    let extra_mode = state.config.url_shortener.extra_path_mode;
    let should_try_extra = extra_mode != ExtraPathMode::Default
        && ((multi_segment && not_found_type == NotFoundType::InvalidShortUrl)
            || (!multi_segment && not_found_type == NotFoundType::Regular404));

    if should_try_extra {
        let parts: Vec<&str> =
            raw_rest.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
        let max_segments = if multi_segment {
            parts.len().saturating_sub(1)
        } else {
            1.min(parts.len().saturating_sub(1))
        };

        for seg_count in 1..=max_segments {
            let candidate_code = parts[..seg_count].join("/");
            let extra_slice = &parts[seg_count..];
            let extra_path = if extra_slice.is_empty() {
                None
            } else {
                Some(format!("/{}", extra_slice.join("/")))
            };

            let identifier = ShortUrlIdentifier::new(candidate_code, domain_opt.clone());
            let mode = state.config.url_shortener.mode;
            let lookup = run_db(state.db.clone(), move |db| async move {
                db.short_urls().find_one_with_domain_fallback(&identifier, mode).await
            })
            .await;
            let Ok(lookup) = lookup else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
            if let Some(entity) = lookup
                && entity.is_enabled(now)
            {
                let applied_extra =
                    if extra_mode == ExtraPathMode::Append { extra_path.as_deref() } else { None };
                return execute_short_url_redirect(
                    state,
                    method,
                    headers,
                    orig_uri,
                    peer_addr,
                    query,
                    &entity,
                    applied_extra,
                    not_found_type,
                )
                .await;
            }
        }
    }

    // 4. NotFoundRedirectHandler + orphan visit tracking
    handle_not_found(state, method, headers, orig_uri, peer_addr, query, not_found_type).await
}

#[allow(clippy::too_many_arguments)]
async fn execute_short_url_redirect(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    orig_uri: &axum::http::Uri,
    peer_addr: Option<IpAddr>,
    query: &RawQuery,
    entity: &ShortUrlEntity,
    extra_path: Option<&str>,
    fallback_not_found_type: NotFoundType,
) -> Response {
    let entity_id = entity.id;
    let Ok(rules) = run_db(state.db.clone(), move |db| async move {
        db.redirect_rules().list_rules(entity_id).await
    })
    .await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };

    let remote_ip = extract_client_ip(headers, peer_addr, &state.config.server.trusted_proxies);
    let geolocation = if state.config.tracking.is_geolocation_relevant() {
        resolve_geolocation(state, headers, peer_addr, remote_ip.as_deref()).await
    } else {
        None
    };

    let user_agent = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok());
    let accept_language = headers.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok());

    let ctx = RedirectContext {
        user_agent,
        accept_language,
        query_params: query.to_btreemap(),
        remote_ip: remote_ip.as_deref(),
        geolocation: geolocation.as_ref(),
        timezone: state.config.server.timezone,
        now: Utc::now(),
    };

    let target_long_url = RedirectRuleMatcher::resolve_long_url(&entity.original_url, &rules, &ctx);

    let resolved_url = build_redirect_url(
        target_long_url,
        orig_uri.query().unwrap_or(""),
        entity.forward_query,
        state.config.tracking.disable_track_param.as_deref(),
        extra_path,
    );

    let Some(allowed) = track_short_url_visit_with_geo(
        state,
        method,
        headers,
        orig_uri,
        query,
        entity,
        Some(resolved_url.clone()),
        remote_ip,
        geolocation,
    )
    .await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if !allowed {
        return handle_not_found(
            state,
            method,
            headers,
            orig_uri,
            peer_addr,
            query,
            fallback_not_found_type,
        )
        .await;
    }

    build_redirect_http_response(state, &resolved_url)
}

async fn handle_not_found(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    orig_uri: &axum::http::Uri,
    peer_addr: Option<IpAddr>,
    query: &RawQuery,
    not_found_type: NotFoundType,
) -> Response {
    let authority = normalize_domain_authority(&extract_request_authority(
        headers,
        &state.config.default_domain,
    ));

    let domain_redirect = if authority.is_empty() {
        None
    } else {
        let auth_lookup = authority.clone();
        let Ok(domain) = run_db(state.db.clone(), move |db| async move {
            db.domains().find_by_authority(&auth_lookup, None).await
        })
        .await
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        domain.and_then(|dom| dom.redirects.get_for_type(not_found_type).map(str::to_string))
    };

    let template = domain_redirect.or_else(|| {
        state
            .config
            .not_found_redirects
            .to_redirects()
            .get_for_type(not_found_type)
            .map(str::to_string)
    });

    let (response, redirect_url) = if let Some(tmpl) = template {
        let resolved = resolve_not_found_redirect_url(&tmpl, &authority, orig_uri.path());
        (build_redirect_http_response(state, &resolved), Some(resolved))
    } else {
        (build_not_found_html_response(method, not_found_type), None)
    };

    if state.config.tracking.track_orphan_visits {
        track_orphan_visit(
            state,
            method,
            headers,
            orig_uri,
            peer_addr,
            query,
            not_found_type,
            redirect_url,
        )
        .await;
    }

    response
}

fn build_redirect_http_response(state: &AppState, location: &str) -> Response {
    let status = match state.config.redirect.status_code {
        RedirectStatus::Status301 => StatusCode::MOVED_PERMANENTLY,
        RedirectStatus::Status302 => StatusCode::FOUND,
        RedirectStatus::Status307 => StatusCode::TEMPORARY_REDIRECT,
        RedirectStatus::Status308 => StatusCode::PERMANENT_REDIRECT,
    };

    let mut builder = Response::builder().status(status).header(header::LOCATION, location);

    if state.config.redirect.status_code.is_permanent() {
        let cc = format!(
            "{},max-age={}",
            state.config.redirect.cache_visibility.as_str(),
            state.config.redirect.cache_lifetime
        );
        builder = builder.header(header::CACHE_CONTROL, cc);
    }

    builder
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn normalize_candidate_slug(raw: &str, trailing_slash_enabled: bool) -> String {
    let trimmed = raw.trim_start_matches('/');
    if trailing_slash_enabled {
        trimmed.trim_end_matches('/').to_string()
    } else {
        trimmed.to_string()
    }
}

fn should_track_request(
    state: &AppState,
    method: &Method,
    query: &RawQuery,
    remote_ip: Option<&str>,
) -> bool {
    if *method == Method::HEAD {
        return false;
    }
    if state.config.tracking.disable_tracking {
        return false;
    }
    if let Some(param) = state.config.tracking.disable_track_param.as_deref()
        && query.has_key(param)
    {
        return false;
    }
    if let Some(ip) = remote_ip
        && !state.config.tracking.disable_tracking_from.is_empty()
        && ip_matches_groups(ip, &state.config.tracking.disable_tracking_from)
    {
        return false;
    }
    true
}

fn cloudflare_location(headers: &HeaderMap) -> Option<VisitLocationDto> {
    let read = |key: &str| headers.get(key).and_then(|v| v.to_str().ok()).unwrap_or("").trim();
    let country = read("cf-ipcountry").to_ascii_uppercase();
    if country == "XX"
        || country == "T1"
        || (!country.is_empty()
            && (country.len() != 2 || !country.bytes().all(|c| c.is_ascii_alphabetic())))
    {
        return None;
    }
    let coordinate = |key, limit: f64| {
        read(key).parse::<f64>().ok().filter(|v| v.abs() <= limit).unwrap_or_default()
    };
    let location = VisitLocationDto::new(
        urlencoding::decode(read("cf-ipcity")).unwrap_or_default().into_owned(),
        country,
        String::new(),
        coordinate("cf-iplatitude", 90.0),
        coordinate("cf-iplongitude", 180.0),
        read("cf-region").to_owned(),
        read("cf-timezone").to_owned(),
    );
    (!location.is_empty).then_some(location)
}

async fn resolve_geolocation(
    state: &AppState,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    remote_ip: Option<&str>,
) -> Option<VisitLocationDto> {
    for strategy in &state.config.geolite.strategies {
        let result = match strategy {
            GeolocationStrategy::Cloudflare
                if crate::extractors::trust_peer(peer, &state.config.server.trusted_proxies) =>
            {
                cloudflare_location(headers)
            }
            GeolocationStrategy::Cloudflare => None,
            GeolocationStrategy::GeoLite2 => {
                let guard = state.geoip.read().await;
                guard
                    .as_ref()
                    .zip(remote_ip)
                    .and_then(|(reader, ip)| reader.resolve_ip_str(ip).ok().flatten())
            }
        };
        if result.is_some() {
            return result;
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn track_short_url_visit(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    orig_uri: &axum::http::Uri,
    peer_addr: Option<IpAddr>,
    query: &RawQuery,
    entity: &ShortUrlEntity,
    redirect_url: Option<String>,
) -> Option<bool> {
    let remote_ip = extract_client_ip(headers, peer_addr, &state.config.server.trusted_proxies);
    let geolocation = if state.config.tracking.is_geolocation_relevant() {
        resolve_geolocation(state, headers, peer_addr, remote_ip.as_deref()).await
    } else {
        None
    };
    track_short_url_visit_with_geo(
        state,
        method,
        headers,
        orig_uri,
        query,
        entity,
        redirect_url,
        remote_ip,
        geolocation,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn track_short_url_visit_with_geo(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    orig_uri: &axum::http::Uri,
    query: &RawQuery,
    entity: &ShortUrlEntity,
    redirect_url: Option<String>,
    remote_ip: Option<String>,
    geolocation: Option<VisitLocationDto>,
) -> Option<bool> {
    if !should_track_request(state, method, query, remote_ip.as_deref()) {
        return Some(true);
    }

    let user_agent = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let referer = headers.get(header::REFERER).and_then(|v| v.to_str().ok()).unwrap_or("");
    let path_and_query =
        orig_uri.path_and_query().map_or_else(|| orig_uri.path(), |pq| pq.as_str());
    let visited_url = build_visited_url(
        headers,
        state.config.is_https_enabled,
        &state.config.default_domain,
        path_and_query,
    );

    let raw_visitor = Visitor::from_params(
        user_agent,
        referer,
        remote_ip.as_deref(),
        &visited_url,
        geolocation,
        redirect_url.as_deref(),
    );
    let visitor = raw_visitor.normalize_for_tracking(&state.config.tracking);
    let now = Utc::now();

    let input = RecordVisitInput {
        short_url_id: Some(entity.id),
        visit_type: VisitType::ValidShortUrl,
        visitor: visitor.clone(),
        date: now,
    };

    let input_for_db = input.clone();
    if entity.max_visits.is_some() {
        let entity_id = entity.id;
        let max_visits = entity.max_visits;
        match run_db(state.db.clone(), move |db| async move {
            db.visits().record_visit_if_within_max(entity_id, max_visits, &input_for_db).await
        })
        .await
        {
            Ok(Some(_)) => {}
            Ok(None) => return Some(false),
            Err(e) => {
                warn!("Failed recording visit for short URL '{}': {e}", entity.short_code);
                return None;
            }
        }
    } else if let Err(e) =
        run_db(
            state.db.clone(),
            move |db| async move { db.visits().record_visit(&input_for_db).await },
        )
        .await
    {
        warn!("Failed recording visit for short URL '{}': {e}", entity.short_code);
        return Some(true);
    }

    let stringifier = ShortUrlStringifier::from_config(
        &state.config.default_domain,
        state.config.is_https_enabled,
        &state.config.base_path,
    );
    let mut short_url_dto = entity.to_dto(&stringifier);
    let summary = &mut short_url_dto.visits_summary;
    summary.total += 1;
    if visitor.potential_bot {
        summary.bots += 1;
    } else {
        summary.non_bots += 1;
    }
    let visit_dto = VisitDto {
        referer: visitor.referer,
        date: now,
        user_agent: visitor.user_agent,
        visit_location: visitor.geolocation,
        potential_bot: visitor.potential_bot,
        visited_url: Some(visitor.visited_url),
        redirect_url: visitor.redirect_url,
    };

    let dispatcher = state.dispatcher.clone();
    crate::db_exec::dispatch(async move {
        dispatcher
            .dispatch_visit_created(VisitDispatchEvent::non_orphan(
                short_url_dto,
                visit_dto,
                VisitType::ValidShortUrl,
                visitor.remote_address,
            ))
            .await;
    });
    Some(true)
}

#[allow(clippy::too_many_arguments)]
async fn track_orphan_visit(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    orig_uri: &axum::http::Uri,
    peer_addr: Option<IpAddr>,
    query: &RawQuery,
    not_found_type: NotFoundType,
    redirect_url: Option<String>,
) {
    let remote_ip = extract_client_ip(headers, peer_addr, &state.config.server.trusted_proxies);
    if !should_track_request(state, method, query, remote_ip.as_deref()) {
        return;
    }

    let geolocation = if state.config.tracking.is_geolocation_relevant() {
        resolve_geolocation(state, headers, peer_addr, remote_ip.as_deref()).await
    } else {
        None
    };
    let user_agent = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let referer = headers.get(header::REFERER).and_then(|v| v.to_str().ok()).unwrap_or("");
    let path_and_query =
        orig_uri.path_and_query().map_or_else(|| orig_uri.path(), |pq| pq.as_str());
    let visited_url = build_visited_url(
        headers,
        state.config.is_https_enabled,
        &state.config.default_domain,
        path_and_query,
    );

    let raw_visitor = Visitor::from_params(
        user_agent,
        referer,
        remote_ip.as_deref(),
        &visited_url,
        geolocation,
        redirect_url.as_deref(),
    );
    let visitor = raw_visitor.normalize_for_tracking(&state.config.tracking);
    let now = Utc::now();

    let visit_type = match not_found_type {
        NotFoundType::BaseUrl => VisitType::BaseUrl,
        NotFoundType::Regular404 => VisitType::Regular404,
        NotFoundType::InvalidShortUrl => VisitType::InvalidShortUrl,
    };

    let input =
        RecordVisitInput { short_url_id: None, visit_type, visitor: visitor.clone(), date: now };

    let input_for_db = input.clone();
    if let Err(e) =
        run_db(
            state.db.clone(),
            move |db| async move { db.visits().record_visit(&input_for_db).await },
        )
        .await
    {
        warn!("Failed recording orphan visit: {e}");
        return;
    }

    let orphan_dto = OrphanVisitDto {
        referer: visitor.referer,
        date: now,
        user_agent: visitor.user_agent,
        visit_location: visitor.geolocation,
        potential_bot: visitor.potential_bot,
        visited_url: Some(visitor.visited_url),
        redirect_url: visitor.redirect_url,
        visit_type,
    };

    let dispatcher = state.dispatcher.clone();
    crate::db_exec::dispatch(async move {
        dispatcher
            .dispatch_visit_created(VisitDispatchEvent::orphan(orphan_dto, visitor.remote_address))
            .await;
    });
}
