use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Serialize;
use serde_json::Value;
use shlink_core::{
    ALL_ITEMS_PER_PAGE, CoreError, DEFAULT_AUTHORITY, DateRange, ListTagsParams, ListVisitsParams,
    Ordering, Pagination, TagInfo, TagOrderableField, VisitDto, normalize_domain_authority,
};

use crate::AppState;
use crate::db_exec::run_db;
use crate::error::RestError;
use crate::extractors::{AuthenticatedApiKey, RawQuery, ShlinkJsonObject, ShlinkQuery};

#[derive(Serialize)]
pub struct TagsListInner<T> {
    pub data: Vec<T>,
    pub pagination: Pagination,
}

#[derive(Serialize)]
pub struct TagsListResponse<T> {
    pub tags: TagsListInner<T>,
}

#[derive(Serialize)]
pub struct VisitsListInner<T> {
    pub data: Vec<T>,
    pub pagination: Pagination,
}

#[derive(Serialize)]
pub struct VisitsListResponse<T> {
    pub visits: VisitsListInner<T>,
}

fn parse_list_tags_params(query: &RawQuery) -> Result<ListTagsParams, RestError> {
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
        Ok(ipp) => ipp.unwrap_or(ALL_ITEMS_PER_PAGE),
        Err(e) => {
            errors.push(("itemsPerPage".to_string(), e));
            ALL_ITEMS_PER_PAGE
        }
    };
    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    let order_by =
        Ordering::<TagOrderableField>::try_from_optional_str(query.get_non_empty("orderBy"))?;

    Ok(ListTagsParams {
        page,
        items_per_page,
        search_term: query.get_non_empty("searchTerm").map(str::to_string),
        order_by,
    })
}

pub fn parse_list_visits_params(
    query: &RawQuery,
    config: &shlink_core::AppConfig,
) -> Result<ListVisitsParams, RestError> {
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
        Ok(ipp) => ipp.unwrap_or(ALL_ITEMS_PER_PAGE),
        Err(e) => {
            errors.push(("itemsPerPage".to_string(), e));
            ALL_ITEMS_PER_PAGE
        }
    };
    let start_date = match query.get_date("startDate", config.server.timezone) {
        Ok(d) => d,
        Err(e) => {
            errors.push(("startDate".to_string(), e));
            None
        }
    };
    let end_date = match query.get_date("endDate", config.server.timezone) {
        Ok(d) => d,
        Err(e) => {
            errors.push(("endDate".to_string(), e));
            None
        }
    };
    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    let exclude_bots = query.get_bool_tolerant("excludeBots", false);
    let default_auth = normalize_domain_authority(&config.default_domain);
    let domain = query.get_non_empty("domain").map(|raw| {
        let norm = normalize_domain_authority(raw);
        if !default_auth.is_empty() && norm.eq_ignore_ascii_case(&default_auth) {
            DEFAULT_AUTHORITY.to_string()
        } else {
            raw.to_string()
        }
    });

    Ok(ListVisitsParams {
        page,
        items_per_page,
        date_range: DateRange::new(start_date, end_date),
        exclude_bots,
        domain,
    })
}

/// `GET /rest/v{1,2,3}/tags`
pub async fn list_tags_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Json<TagsListResponse<String>>, RestError> {
    let params = parse_list_tags_params(&query)?;
    let (data, pagination) = run_db(state.db.clone(), move |db| async move {
        db.tags().list_tags(&params, Some(&api_key)).await
    })
    .await?;
    Ok(Json(TagsListResponse { tags: TagsListInner { data, pagination } }))
}

/// `GET /rest/v{1,2,3}/tags/stats`
pub async fn tags_stats_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Json<TagsListResponse<TagInfo>>, RestError> {
    let params = parse_list_tags_params(&query)?;
    let (data, pagination) = run_db(state.db.clone(), move |db| async move {
        db.tags().list_tags_stats(&params, Some(&api_key)).await
    })
    .await?;
    Ok(Json(TagsListResponse { tags: TagsListInner { data, pagination } }))
}

/// `PUT /rest/v{1,2,3}/tags`
pub async fn rename_tag_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    ShlinkJsonObject(body): ShlinkJsonObject,
) -> Result<StatusCode, RestError> {
    if !api_key.can_manage_tags() {
        return Err(RestError(CoreError::forbidden_tag_renaming()));
    }

    let mut errors = Vec::new();
    let old_name = match body.get("oldName").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => {
            errors.push(("oldName".to_string(), "oldName must be a non-empty string".to_string()));
            String::new()
        }
    };
    let new_name = match body.get("newName").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => {
            errors.push(("newName".to_string(), "newName must be a non-empty string".to_string()));
            String::new()
        }
    };

    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    run_db(state.db.clone(), move |db| async move {
        db.tags().rename(&old_name, &new_name, Some(&api_key)).await
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /rest/v{1,2,3}/tags`
pub async fn delete_tags_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<StatusCode, RestError> {
    if !api_key.can_manage_tags() {
        return Err(RestError(CoreError::forbidden_tag_deletion()));
    }

    let tags = query.get_array("tags");
    run_db(
        state.db.clone(),
        move |db| async move { db.tags().delete(&tags, Some(&api_key)).await },
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /rest/v{1,2,3}/tags/{tag}/visits`
pub async fn tag_visits_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    Path(tag): Path<String>,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Json<VisitsListResponse<VisitDto>>, RestError> {
    let params = parse_list_visits_params(&query, &state.config)?;
    let (data, pagination) = run_db(state.db.clone(), move |db| async move {
        db.visits().list_tag_visits(&tag, &params, Some(&api_key)).await
    })
    .await?;
    Ok(Json(VisitsListResponse { visits: VisitsListInner { data, pagination } }))
}
