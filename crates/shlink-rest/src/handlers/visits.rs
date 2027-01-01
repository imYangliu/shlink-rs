use axum::Json;
use axum::extract::State;
use serde::Serialize;
use shlink_core::{
    ALL_ITEMS_PER_PAGE, CoreError, DateRange, ListOrphanVisitsParams, ListVisitsParams,
    OrphanVisitDto, OrphanVisitType, Pagination, VisitDto, VisitStats,
};

use crate::AppState;
use crate::db_exec::run_db;
use crate::error::RestError;
use crate::extractors::{AuthenticatedApiKey, ShlinkQuery};
use crate::handlers::tags::parse_list_visits_params;

#[derive(Serialize)]
pub struct GlobalVisitsResponse {
    pub visits: VisitStats,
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedVisitsResponse {
    pub deleted_visits: u64,
}

/// `GET /rest/v{1,2,3}/visits`
pub async fn global_visits_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
) -> Result<Json<GlobalVisitsResponse>, RestError> {
    let visits =
        run_db(
            state.db.clone(),
            move |db| async move { db.visits().get_stats(Some(&api_key)).await },
        )
        .await?;
    Ok(Json(GlobalVisitsResponse { visits }))
}

/// `GET /rest/v{1,2,3}/visits/orphan`
pub async fn orphan_visits_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Json<VisitsListResponse<OrphanVisitDto>>, RestError> {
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
    let orphan_type = match query.get_non_empty("type") {
        None => None,
        Some(raw) => {
            if let Some(t) = OrphanVisitType::from_str_opt(raw) {
                Some(t)
            } else {
                errors.push(("type".to_string(), format!("invalid orphan visit type '{raw}'")));
                None
            }
        }
    };

    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    let params = ListOrphanVisitsParams {
        base: ListVisitsParams {
            page,
            items_per_page,
            date_range: DateRange::new(start_date, end_date),
            exclude_bots: query.get_bool_tolerant("excludeBots", false),
            domain: query.get_non_empty("domain").map(str::to_string),
        },
        orphan_type,
    };

    let default_dom = state.config.default_domain.clone();
    let (data, pagination) = run_db(state.db.clone(), move |db| async move {
        db.visits().list_orphan_visits(&params, &default_dom, Some(&api_key)).await
    })
    .await?;

    Ok(Json(VisitsListResponse { visits: VisitsListInner { data, pagination } }))
}

/// `DELETE /rest/v{1,2,3}/visits/orphan`
pub async fn delete_orphan_visits_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
) -> Result<Json<DeletedVisitsResponse>, RestError> {
    if api_key.forbids_orphan_visits() {
        return Ok(Json(DeletedVisitsResponse { deleted_visits: 0 }));
    }
    let deleted_visits =
        run_db(state.db.clone(), move |db| async move { db.visits().delete_orphan_visits().await })
            .await?;
    Ok(Json(DeletedVisitsResponse { deleted_visits }))
}

/// `GET /rest/v{1,2,3}/visits/non-orphan`
pub async fn non_orphan_visits_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Json<VisitsListResponse<VisitDto>>, RestError> {
    let params = parse_list_visits_params(&query, &state.config)?;
    let (data, pagination) = run_db(state.db.clone(), move |db| async move {
        db.visits().list_non_orphan_visits(&params, Some(&api_key)).await
    })
    .await?;

    Ok(Json(VisitsListResponse { visits: VisitsListInner { data, pagination } }))
}
