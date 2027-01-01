use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Map, Value};
use shlink_core::serde_dates::{Tz, parse_in_timezone};
use shlink_core::{
    CoreError, DEFAULT_SHORT_URLS_ITEMS_PER_PAGE, DateRange, ListShortUrlsParams, Ordering,
    Pagination, RedirectCondition, RedirectConditionType, SetShortUrlRedirectRule,
    ShortUrlCreationInput, ShortUrlDto, ShortUrlEdition, ShortUrlIdentifier,
    ShortUrlOrderableField, ShortUrlRedirectRule, ShortUrlStringifier, TagsMode, TriState,
    VisitDto, validate_long_url, validate_short_url_creation,
};

use crate::AppState;
use crate::db_exec::run_db;
use crate::error::RestError;
use crate::extractors::{
    AuthenticatedApiKey, RawQuery, ShlinkJsonObject, ShlinkQuery, drop_default_domain,
};
use crate::handlers::tags::parse_list_visits_params;
use crate::handlers::visits::DeletedVisitsResponse;

#[derive(Serialize)]
pub struct ShortUrlsListInner {
    pub data: Vec<ShortUrlDto>,
    pub pagination: Pagination,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortUrlsListResponse {
    pub short_urls: ShortUrlsListInner,
}

#[derive(Serialize)]
pub struct VisitsListInner {
    pub data: Vec<VisitDto>,
    pub pagination: Pagination,
}

#[derive(Serialize)]
pub struct VisitsListResponse {
    pub visits: VisitsListInner,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedirectRulesResponse {
    pub default_long_url: String,
    pub redirect_rules: Vec<ShortUrlRedirectRule>,
}

fn make_stringifier(state: &AppState) -> ShortUrlStringifier {
    ShortUrlStringifier::from_config(
        &state.config.default_domain,
        state.config.is_https_enabled,
        &state.config.base_path,
    )
}

/// `GET /rest/v{1,2,3}/short-urls`
pub async fn list_short_urls_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Json<ShortUrlsListResponse>, RestError> {
    let mut errors = Vec::new();
    let page = match query.get_u64("page") {
        Ok(p) => p.unwrap_or(1).max(1),
        Err(e) => {
            errors.push(("page".to_string(), e));
            1
        }
    };
    let items_per_page = match query.get_i64("itemsPerPage") {
        Ok(Some(v)) if v < -1 => {
            errors.push(("itemsPerPage".to_string(), "Invalid page size".to_string()));
            1
        }
        Ok(ipp) => ipp.unwrap_or(DEFAULT_SHORT_URLS_ITEMS_PER_PAGE),
        Err(e) => {
            errors.push(("itemsPerPage".to_string(), e));
            DEFAULT_SHORT_URLS_ITEMS_PER_PAGE
        }
    };
    let start_date = match query.get_date("startDate", state.config.server.timezone) {
        Ok(d) => d,
        Err(e) => {
            errors.push(("startDate".to_string(), e));
            None
        }
    };
    let end_date = match query.get_date("endDate", state.config.server.timezone) {
        Ok(d) => d,
        Err(e) => {
            errors.push(("endDate".to_string(), e));
            None
        }
    };

    let order_by =
        Ordering::<ShortUrlOrderableField>::try_from_optional_str(query.get_non_empty("orderBy"));
    if order_by.is_err() {
        errors.push(("orderBy".into(), "Invalid ordering".into()));
    }
    for field in ["tagsMode", "excludeTagsMode"] {
        if query
            .get_non_empty(field)
            .is_some_and(|v| !v.eq_ignore_ascii_case("all") && !v.eq_ignore_ascii_case("any"))
        {
            errors.push((field.to_string(), "Expected all or any".to_string()));
        }
    }
    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    let tags_mode = match query.get_non_empty("tagsMode") {
        Some(m) if m.eq_ignore_ascii_case("all") => TagsMode::All,
        _ => TagsMode::Any,
    };
    let exclude_tags_mode = match query.get_non_empty("excludeTagsMode") {
        Some(m) if m.eq_ignore_ascii_case("all") => TagsMode::All,
        _ => TagsMode::Any,
    };

    let raw_api_key_name = query.get_non_empty("apiKeyName").map(str::to_string);
    let api_key_name = raw_api_key_name
        .filter(|name| api_key.is_admin() || api_key.name.as_deref() == Some(name.as_str()));

    let order_by = order_by?;
    let params = ListShortUrlsParams {
        page,
        items_per_page,
        search_term: query.get_non_empty("searchTerm").map(str::to_string),
        tags: query.get_array("tags"),
        tags_mode,
        exclude_tags: query.get_array("excludeTags"),
        exclude_tags_mode,
        order_by,
        date_range: DateRange::new(start_date, end_date),
        exclude_max_visits_reached: query.get_bool_tolerant("excludeMaxVisitsReached", false),
        exclude_past_valid_until: query.get_bool_tolerant("excludePastValidUntil", false),
        domain: query.get_non_empty("domain").map(str::to_string),
        api_key_name,
    };

    let default_domain = state.config.default_domain.clone();
    let (entities, pagination) = run_db(state.db.clone(), move |db| async move {
        db.short_urls().list_with_default_domain(&params, Some(&api_key), &default_domain).await
    })
    .await?;
    let stringifier = make_stringifier(&state);
    let data = entities.iter().map(|e| e.to_dto(&stringifier)).collect();

    Ok(Json(ShortUrlsListResponse { short_urls: ShortUrlsListInner { data, pagination } }))
}

/// `POST /rest/v{1,2,3}/short-urls`
pub async fn create_short_url_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    ShlinkJsonObject(body): ShlinkJsonObject,
) -> Result<Json<ShortUrlDto>, RestError> {
    let input = parse_creation_input(&body, &state, &api_key)?;
    let dto = execute_create_short_url(&state, &api_key, input).await?;
    Ok(Json(dto))
}

/// `GET /rest/v{1,2,3}/short-urls/shorten` (uses `?apiKey=...` query auth).
pub async fn shorten_short_url_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    headers: HeaderMap,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Response, RestError> {
    let long_url = match query.get_non_empty("longUrl") {
        Some(u) => u.to_string(),
        None => {
            return Err(RestError(CoreError::validation([(
                "longUrl".to_string(),
                "longUrl is required".to_string(),
            )])));
        }
    };

    let domain = api_key.domain_role_scope().and_then(|(_, auth)| auth.map(str::to_string));

    let input = ShortUrlCreationInput {
        long_url,
        forward_query: true,
        domain,
        author_api_key_id: Some(api_key.id),
        ..ShortUrlCreationInput::default()
    };

    let dto = execute_create_short_url(&state, &api_key, input).await?;

    let wants_plain = if let Some(fmt) = query.get_non_empty("format") {
        fmt.eq_ignore_ascii_case("txt")
    } else {
        headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| raw.split(',').next())
            .is_some_and(|first| first.to_ascii_lowercase().contains("text/plain"))
    };

    if wants_plain {
        Ok(Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/plain")
            .body(Body::from(dto.short_url))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()))
    } else {
        Ok(Json(dto).into_response())
    }
}

async fn execute_create_short_url(
    state: &AppState,
    api_key: &shlink_core::ApiKey,
    input: ShortUrlCreationInput,
) -> Result<ShortUrlDto, RestError> {
    let mut creation = validate_short_url_creation(input, &state.config.url_shortener)?;
    let stringifier = make_stringifier(state);

    if creation.find_if_exists {
        let creation_check = creation.clone();
        let key_check = api_key.clone();
        if let Some(existing) = run_db(state.db.clone(), move |db| async move {
            db.short_urls().find_one_matching(&creation_check, Some(&key_check)).await
        })
        .await?
        {
            return Ok(existing.to_dto(&stringifier));
        }
    }

    if creation.title.is_none()
        && state.config.url_shortener.auto_resolve_titles
        && let Some(resolved) = state.title_resolver.resolve_title(&creation.long_url).await
    {
        creation.title = Some(resolved);
        creation.title_was_auto_resolved = true;
    }

    let key_create = api_key.clone();
    let entity = run_db(state.db.clone(), move |db| async move {
        db.short_urls().create(&creation, Some(&key_create)).await
    })
    .await?;
    let dto = entity.to_dto(&stringifier);

    let dispatcher = state.dispatcher.clone();
    let dto_for_event = dto.clone();
    crate::db_exec::dispatch(async move {
        dispatcher.dispatch_short_url_created(&dto_for_event).await;
    });

    Ok(dto)
}

#[allow(clippy::too_many_lines)]
fn parse_creation_input(
    body: &Map<String, Value>,
    state: &AppState,
    api_key: &shlink_core::ApiKey,
) -> Result<ShortUrlCreationInput, RestError> {
    let mut errors = Vec::new();

    let long_url = match body.get("longUrl").and_then(Value::as_str) {
        Some(u) if !u.trim().is_empty() => u.to_string(),
        _ => {
            errors.push((
                "longUrl".to_string(),
                "longUrl is required and must be a non-empty string".to_string(),
            ));
            String::new()
        }
    };

    let valid_since =
        parse_opt_date_field(state.config.server.timezone, body, "validSince", &mut errors);
    let valid_until =
        parse_opt_date_field(state.config.server.timezone, body, "validUntil", &mut errors);

    let max_visits = match body.get("maxVisits") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) if i32::try_from(v).is_ok() => Some(v),
            _ => {
                errors.push((
                    "maxVisits".to_string(),
                    "maxVisits must be an integer in 0..=2147483647".to_string(),
                ));
                None
            }
        },
        Some(_) => {
            errors.push((
                "maxVisits".to_string(),
                "maxVisits must be an integer in 0..=2147483647".to_string(),
            ));
            None
        }
    };

    let tags = match body.get("tags") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                if let Some(s) = item.as_str() {
                    out.push(s.to_string());
                } else {
                    errors
                        .push(("tags".to_string(), "tags must be an array of strings".to_string()));
                    break;
                }
            }
            out
        }
        Some(_) => {
            errors.push(("tags".to_string(), "tags must be an array of strings".to_string()));
            Vec::new()
        }
    };

    let title = match body.get("title") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(("title".to_string(), "title must be a string or null".to_string()));
            None
        }
    };

    let crawlable = parse_opt_bool_field(body, "crawlable", false, &mut errors);
    let forward_query = parse_opt_bool_field(body, "forwardQuery", true, &mut errors);
    let find_if_exists = parse_opt_bool_field(body, "findIfExists", false, &mut errors);

    let custom_slug = match body.get("customSlug") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(("customSlug".to_string(), "customSlug must be a string".to_string()));
            None
        }
    };

    let path_prefix = match body.get("pathPrefix") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(("pathPrefix".to_string(), "pathPrefix must be a string".to_string()));
            None
        }
    };

    let short_code_length = match body.get("shortCodeLength") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) if i32::try_from(v).is_ok() => usize::try_from(v).ok(),
            _ => {
                errors.push((
                    "shortCodeLength".to_string(),
                    "shortCodeLength must be a positive integer".to_string(),
                ));
                None
            }
        },
        Some(_) => {
            errors.push((
                "shortCodeLength".to_string(),
                "shortCodeLength must be a positive integer".to_string(),
            ));
            None
        }
    };

    let raw_domain = match body.get("domain") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(("domain".to_string(), "domain must be a string".to_string()));
            None
        }
    };

    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    // DropDefaultDomainFromRequest + OverrideDomainMiddleware
    let mut domain = drop_default_domain(raw_domain, &state.config.default_domain);
    if let Some((_, Some(auth))) = api_key.domain_role_scope() {
        domain = Some(auth.to_string());
    }

    Ok(ShortUrlCreationInput {
        long_url,
        valid_since,
        valid_until,
        max_visits,
        tags,
        title,
        title_was_auto_resolved: false,
        crawlable,
        forward_query,
        custom_slug,
        path_prefix,
        find_if_exists,
        domain,
        short_code_length,
        author_api_key_id: Some(api_key.id),
    })
}

fn parse_opt_date_field(
    zone: Tz,
    body: &Map<String, Value>,
    field: &str,
    errors: &mut Vec<(String, String)>,
) -> Option<DateTime<Utc>> {
    match body.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => {
            if let Some(dt) = parse_in_timezone(s, zone) {
                Some(dt)
            } else {
                errors.push((
                    field.to_string(),
                    format!("{field} must be a valid ISO-8601 datetime"),
                ));
                None
            }
        }
        Some(_) => {
            errors.push((field.to_string(), format!("{field} must be an ISO-8601 string or null")));
            None
        }
    }
}

fn parse_tristate_date_field(
    zone: Tz,
    body: &Map<String, Value>,
    field: &str,
    errors: &mut Vec<(String, String)>,
) -> TriState<DateTime<Utc>> {
    match body.get(field) {
        None => TriState::Missing,
        Some(Value::Null) => TriState::Null,
        Some(Value::String(s)) if s.trim().is_empty() => TriState::Null,
        Some(Value::String(s)) => {
            if let Some(dt) = parse_in_timezone(s, zone) {
                TriState::Value(dt)
            } else {
                errors.push((
                    field.to_string(),
                    format!("{field} must be a valid ISO-8601 datetime"),
                ));
                TriState::Missing
            }
        }
        Some(_) => {
            errors.push((field.to_string(), format!("{field} must be an ISO-8601 string or null")));
            TriState::Missing
        }
    }
}

fn parse_opt_bool_field(
    body: &Map<String, Value>,
    field: &str,
    default: bool,
    errors: &mut Vec<(String, String)>,
) -> bool {
    match body.get(field) {
        None | Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            errors.push((field.to_string(), format!("{field} must be a boolean")));
            default
        }
    }
}

enum ShortUrlSubRoute<'a> {
    ShortUrl(&'a str),
    Visits(&'a str),
    RedirectRules(&'a str),
}

fn classify_short_url_rest(
    rest: &str,
    multi_segment: bool,
) -> Result<ShortUrlSubRoute<'_>, RestError> {
    let trimmed = rest.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err(RestError(CoreError::RouteNotFound));
    }

    let (route, short_code) = if let Some(code) = trimmed.strip_suffix("/visits") {
        (ShortUrlSubRoute::Visits(code), code)
    } else if let Some(code) = trimmed.strip_suffix("/redirect-rules") {
        (ShortUrlSubRoute::RedirectRules(code), code)
    } else {
        (ShortUrlSubRoute::ShortUrl(trimmed), trimmed)
    };

    if short_code.is_empty() || (!multi_segment && short_code.contains('/')) {
        return Err(RestError(CoreError::RouteNotFound));
    }

    Ok(route)
}

fn identifier_from_query(
    short_code: &str,
    query: &RawQuery,
    state: &AppState,
) -> ShortUrlIdentifier {
    let domain = drop_default_domain(
        query.get_non_empty("domain").map(str::to_string),
        &state.config.default_domain,
    );
    ShortUrlIdentifier::new(short_code, domain)
}

/// `GET /rest/v{1,2,3}/short-urls/{*rest}`
pub async fn short_url_wildcard_get(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    Path(rest): Path<String>,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Response, RestError> {
    match classify_short_url_rest(&rest, state.config.url_shortener.multi_segment_slugs_enabled)? {
        ShortUrlSubRoute::ShortUrl(short_code) => {
            let identifier = identifier_from_query(short_code, &query, &state);
            let id_lookup = identifier.clone();
            let entity = run_db(state.db.clone(), move |db| async move {
                db.short_urls().find_one(&id_lookup, Some(&api_key)).await
            })
            .await?
            .ok_or(RestError(CoreError::ShortUrlNotFound {
                short_code: identifier.short_code,
                domain: identifier.domain,
            }))?;
            let stringifier = make_stringifier(&state);
            Ok(Json(entity.to_dto(&stringifier)).into_response())
        }
        ShortUrlSubRoute::Visits(short_code) => {
            let identifier = identifier_from_query(short_code, &query, &state);
            let params = parse_list_visits_params(&query, &state.config)?;
            let (data, pagination) = run_db(state.db.clone(), move |db| async move {
                db.visits().list_short_url_visits(&identifier, &params, Some(&api_key)).await
            })
            .await?;
            Ok(Json(VisitsListResponse { visits: VisitsListInner { data, pagination } })
                .into_response())
        }
        ShortUrlSubRoute::RedirectRules(short_code) => {
            let identifier = identifier_from_query(short_code, &query, &state);
            let id_lookup = identifier.clone();
            let (short_url, redirect_rules) = run_db(state.db.clone(), move |db| async move {
                let short_url = db.short_urls().find_one(&id_lookup, Some(&api_key)).await?;
                match short_url {
                    Some(su) => {
                        let rules = db.redirect_rules().list_rules(su.id).await?;
                        shlink_db::DbResult::Ok(Some((su, rules)))
                    }
                    None => shlink_db::DbResult::Ok(None),
                }
            })
            .await?
            .ok_or(RestError(CoreError::ShortUrlNotFound {
                short_code: identifier.short_code,
                domain: identifier.domain,
            }))?;
            Ok(Json(RedirectRulesResponse {
                default_long_url: short_url.original_url,
                redirect_rules,
            })
            .into_response())
        }
    }
}

/// `PATCH /rest/v{1,2,3}/short-urls/{*rest}`
pub async fn short_url_wildcard_patch(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    Path(rest): Path<String>,
    ShlinkQuery(query): ShlinkQuery,
    ShlinkJsonObject(body): ShlinkJsonObject,
) -> Result<Response, RestError> {
    match classify_short_url_rest(&rest, state.config.url_shortener.multi_segment_slugs_enabled)? {
        ShortUrlSubRoute::ShortUrl(short_code) => {
            let identifier = identifier_from_query(short_code, &query, &state);
            let mut edition = parse_edition_input(state.config.server.timezone, &body)?;
            if state.config.url_shortener.auto_resolve_titles
                && edition.long_url.is_some()
                && !edition.title.is_provided()
            {
                let lookup = identifier.clone();
                let key = api_key.clone();
                let current = run_db(state.db.clone(), move |db| async move {
                    db.short_urls().find_one(&lookup, Some(&key)).await
                })
                .await?
                .ok_or_else(|| {
                    RestError(CoreError::ShortUrlNotFound {
                        short_code: identifier.short_code.clone(),
                        domain: identifier.domain.clone(),
                    })
                })?;
                state
                    .title_resolver
                    .refresh_edition(
                        &mut edition,
                        &current.original_url,
                        current.title.is_some() && !current.title_was_auto_resolved,
                    )
                    .await;
            }
            let updated = run_db(state.db.clone(), move |db| async move {
                db.short_urls().update(&identifier, &edition, Some(&api_key)).await
            })
            .await?;
            let stringifier = make_stringifier(&state);
            Ok(Json(updated.to_dto(&stringifier)).into_response())
        }
        ShortUrlSubRoute::RedirectRules(short_code) => {
            handle_set_redirect_rules(&state, &api_key, short_code, &query, &body).await
        }
        ShortUrlSubRoute::Visits(_) => Err(RestError(CoreError::RouteNotFound)),
    }
}

/// `POST /rest/v{1,2,3}/short-urls/{*rest}`
pub async fn short_url_wildcard_post(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    Path(rest): Path<String>,
    ShlinkQuery(query): ShlinkQuery,
    ShlinkJsonObject(body): ShlinkJsonObject,
) -> Result<Response, RestError> {
    match classify_short_url_rest(&rest, state.config.url_shortener.multi_segment_slugs_enabled)? {
        ShortUrlSubRoute::RedirectRules(short_code) => {
            handle_set_redirect_rules(&state, &api_key, short_code, &query, &body).await
        }
        ShortUrlSubRoute::ShortUrl(_) | ShortUrlSubRoute::Visits(_) => {
            Err(RestError(CoreError::RouteNotFound))
        }
    }
}

/// `DELETE /rest/v{1,2,3}/short-urls/{*rest}`
pub async fn short_url_wildcard_delete(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    Path(rest): Path<String>,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Response, RestError> {
    if state.config.url_shortener.multi_segment_slugs_enabled && rest.ends_with("/visits") {
        let exact = identifier_from_query(&rest, &query, &state);
        if run_db(state.db.clone(), move |db| async move {
            db.short_urls().find_one(&exact, None).await
        })
        .await?
        .is_some()
        {
            return Err(CoreError::InvalidArgument(
                "Ambiguous legacy short code, refusing deletion".into(),
            )
            .into());
        }
    }
    match classify_short_url_rest(&rest, state.config.url_shortener.multi_segment_slugs_enabled)? {
        ShortUrlSubRoute::ShortUrl(short_code) => {
            let identifier = identifier_from_query(short_code, &query, &state);
            let threshold_cfg = state.config.delete_short_urls;
            run_db(state.db.clone(), move |db| async move {
                db.short_urls().delete(&identifier, false, threshold_cfg, Some(&api_key)).await
            })
            .await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        ShortUrlSubRoute::Visits(short_code) => {
            let identifier = identifier_from_query(short_code, &query, &state);
            let deleted_visits = run_db(state.db.clone(), move |db| async move {
                db.visits().delete_short_url_visits(&identifier, Some(&api_key)).await
            })
            .await?;
            Ok(Json(DeletedVisitsResponse { deleted_visits }).into_response())
        }
        ShortUrlSubRoute::RedirectRules(_) => Err(RestError(CoreError::RouteNotFound)),
    }
}

#[allow(clippy::too_many_lines)]
fn parse_edition_input(zone: Tz, body: &Map<String, Value>) -> Result<ShortUrlEdition, RestError> {
    let mut errors = Vec::new();

    let long_url = match body.get("longUrl") {
        None => None,
        Some(Value::String(raw)) => match validate_long_url(raw) {
            Ok(valid) => Some(valid),
            Err(e) => {
                errors.push(("longUrl".to_string(), e));
                None
            }
        },
        Some(_) => {
            errors.push(("longUrl".to_string(), "longUrl must be a valid URL string".to_string()));
            None
        }
    };

    let valid_since = parse_tristate_date_field(zone, body, "validSince", &mut errors);
    let valid_until = parse_tristate_date_field(zone, body, "validUntil", &mut errors);

    let max_visits = match body.get("maxVisits") {
        None => TriState::Missing,
        Some(Value::Null) => TriState::Null,
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) if i32::try_from(v).is_ok() => TriState::Value(v),
            _ => {
                errors.push((
                    "maxVisits".to_string(),
                    "maxVisits must be an integer in 0..=2147483647".to_string(),
                ));
                TriState::Missing
            }
        },
        Some(_) => {
            errors.push((
                "maxVisits".to_string(),
                "maxVisits must be an integer in 0..=2147483647 or null".to_string(),
            ));
            TriState::Missing
        }
    };

    let tags = match body.get("tags") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                if let Some(s) = item.as_str() {
                    out.push(s.to_string());
                } else {
                    errors
                        .push(("tags".to_string(), "tags must be an array of strings".to_string()));
                    break;
                }
            }
            Some(out)
        }
        Some(_) => {
            errors.push(("tags".to_string(), "tags must be an array of strings".to_string()));
            None
        }
    };

    let title = match body.get("title") {
        None => TriState::Missing,
        Some(Value::Null) => TriState::Null,
        Some(Value::String(s)) => TriState::Value(s.clone()),
        Some(_) => {
            errors.push(("title".to_string(), "title must be a string or null".to_string()));
            TriState::Missing
        }
    };

    let crawlable = match body.get("crawlable") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => {
            errors.push(("crawlable".to_string(), "crawlable must be a boolean".to_string()));
            None
        }
    };

    let forward_query = match body.get("forwardQuery") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => {
            errors.push(("forwardQuery".to_string(), "forwardQuery must be a boolean".to_string()));
            None
        }
    };

    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    Ok(ShortUrlEdition {
        long_url,
        valid_since,
        valid_until,
        max_visits,
        tags,
        title,
        title_was_auto_resolved: false,
        crawlable,
        forward_query,
    })
}

async fn handle_set_redirect_rules(
    state: &AppState,
    api_key: &shlink_core::ApiKey,
    short_code: &str,
    query: &RawQuery,
    body: &Map<String, Value>,
) -> Result<Response, RestError> {
    let identifier = identifier_from_query(short_code, query, state);
    let rules = parse_redirect_rules_payload(body, state.config.server.timezone)?;
    let id_lookup = identifier.clone();
    let key_lookup = api_key.clone();
    let (short_url, saved) = run_db(state.db.clone(), move |db| async move {
        let short_url = db.short_urls().find_one(&id_lookup, Some(&key_lookup)).await?;
        match short_url {
            Some(su) => {
                let saved = db.redirect_rules().set_rules(su.id, &rules).await?;
                shlink_db::DbResult::Ok(Some((su, saved)))
            }
            None => shlink_db::DbResult::Ok(None),
        }
    })
    .await?
    .ok_or(RestError(CoreError::ShortUrlNotFound {
        short_code: identifier.short_code,
        domain: identifier.domain,
    }))?;

    Ok(Json(RedirectRulesResponse {
        default_long_url: short_url.original_url,
        redirect_rules: saved,
    })
    .into_response())
}

#[allow(clippy::too_many_lines)]
fn parse_redirect_rules_payload(
    body: &Map<String, Value>,
    timezone: Tz,
) -> Result<Vec<SetShortUrlRedirectRule>, RestError> {
    let mut errors = Vec::new();
    let Some(Value::Array(raw_rules)) = body.get("redirectRules") else {
        return Err(RestError(CoreError::validation([(
            "redirectRules".to_string(),
            "redirectRules must be an array".to_string(),
        )])));
    };

    let mut rules = Vec::with_capacity(raw_rules.len());
    for (r_idx, raw_rule) in raw_rules.iter().enumerate() {
        let Some(rule_obj) = raw_rule.as_object() else {
            errors.push((format!("redirectRules[{r_idx}]"), "rule must be an object".to_string()));
            continue;
        };

        let long_url = if let Some(u) = rule_obj.get("longUrl").and_then(Value::as_str) {
            match validate_long_url(u) {
                Ok(valid) => valid,
                Err(e) => {
                    errors.push((format!("redirectRules[{r_idx}].longUrl"), e));
                    String::new()
                }
            }
        } else {
            errors.push((
                format!("redirectRules[{r_idx}].longUrl"),
                "longUrl is required".to_string(),
            ));
            String::new()
        };

        let Some(Value::Array(raw_conds)) = rule_obj.get("conditions") else {
            errors.push((
                format!("redirectRules[{r_idx}].conditions"),
                "conditions must be an array".to_string(),
            ));
            continue;
        };

        if raw_conds.is_empty() {
            errors.push((
                format!("redirectRules[{r_idx}].conditions"),
                "conditions cannot be empty".to_string(),
            ));
            continue;
        }

        let mut conditions = Vec::with_capacity(raw_conds.len());
        for (c_idx, raw_cond) in raw_conds.iter().enumerate() {
            let Some(cond_obj) = raw_cond.as_object() else {
                errors.push((
                    format!("redirectRules[{r_idx}].conditions[{c_idx}]"),
                    "condition must be an object".to_string(),
                ));
                continue;
            };

            let Some(cond_type) = cond_obj
                .get("type")
                .and_then(Value::as_str)
                .and_then(RedirectConditionType::from_str_opt)
            else {
                errors.push((
                    format!("redirectRules[{r_idx}].conditions[{c_idx}].type"),
                    "invalid condition type".to_string(),
                ));
                continue;
            };

            let match_key = match cond_obj.get("matchKey") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => {
                    errors.push((
                        format!("redirectRules[{r_idx}].conditions[{c_idx}].matchKey"),
                        "matchKey must be a string or null".to_string(),
                    ));
                    None
                }
            };

            let match_value = match cond_obj.get("matchValue") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => {
                    errors.push((
                        format!("redirectRules[{r_idx}].conditions[{c_idx}].matchValue"),
                        "matchValue must be a string or null".to_string(),
                    ));
                    None
                }
            };

            let key_required = matches!(
                cond_type,
                RedirectConditionType::QueryParam
                    | RedirectConditionType::AnyValueQueryParam
                    | RedirectConditionType::ValuelessQueryParam
            );
            if key_required && match_key.as_deref().is_none_or(|k| k.trim().is_empty()) {
                errors.push((
                    format!("redirectRules[{r_idx}].conditions[{c_idx}].matchKey"),
                    "matchKey is required for query-param conditions".to_string(),
                ));
                continue;
            }

            let value_required = !matches!(
                cond_type,
                RedirectConditionType::AnyValueQueryParam
                    | RedirectConditionType::ValuelessQueryParam
            );
            if value_required {
                match match_value.as_deref() {
                    Some(v) if !v.is_empty() && cond_type.is_valid_in_zone(v, timezone) => {}
                    _ => {
                        errors.push((
                            format!("redirectRules[{r_idx}].conditions[{c_idx}].matchValue"),
                            "invalid matchValue for condition type".to_string(),
                        ));
                        continue;
                    }
                }
            }

            conditions.push(RedirectCondition {
                condition_type: cond_type,
                match_key,
                match_value,
            });
        }

        rules.push(SetShortUrlRedirectRule { long_url, conditions });
    }

    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    Ok(rules)
}
