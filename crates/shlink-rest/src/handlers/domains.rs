use axum::Json;
use axum::extract::{Path, State};
use serde::Serialize;
use serde_json::{Map, Value};
use shlink_core::{
    CoreError, DEFAULT_AUTHORITY, DomainItem, NotFoundRedirects, Pagination, Role, TriState,
    VisitDto, normalize_domain_authority, validate_long_url,
};

use crate::AppState;
use crate::db_exec::run_db;
use crate::error::RestError;
use crate::extractors::{AuthenticatedApiKey, ShlinkJsonObject, ShlinkQuery};
use crate::handlers::tags::parse_list_visits_params;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainsInner {
    pub data: Vec<DomainItem>,
    pub default_redirects: NotFoundRedirects,
}

#[derive(Serialize)]
pub struct DomainsResponse {
    pub domains: DomainsInner,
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

/// `GET /rest/v{1,2,3}/domains`
pub async fn list_domains_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
) -> Result<Json<DomainsResponse>, RestError> {
    let key_clone = api_key.clone();
    let all_domains = run_db(state.db.clone(), move |db| async move {
        db.domains().list_domains(Some(&key_clone)).await
    })
    .await?;
    let default_authority = normalize_domain_authority(&state.config.default_domain);

    let mut default_entity = None;
    let mut non_default_items = Vec::with_capacity(all_domains.len());

    for dom in all_domains {
        if !default_authority.is_empty() && dom.authority == default_authority {
            default_entity = Some(dom);
        } else {
            non_default_items.push(DomainItem {
                domain: dom.authority,
                is_default: false,
                redirects: dom.redirects,
            });
        }
    }

    let mut items = Vec::with_capacity(non_default_items.len() + 1);
    if !api_key.has_role(Role::DomainSpecific) {
        items.push(DomainItem {
            domain: state.config.default_domain.clone(),
            is_default: true,
            redirects: default_entity.map_or_else(NotFoundRedirects::default, |d| d.redirects),
        });
    }
    items.extend(non_default_items);

    Ok(Json(DomainsResponse {
        domains: DomainsInner {
            data: items,
            default_redirects: state.config.not_found_redirects.to_redirects(),
        },
    }))
}

fn parse_redirect_field(
    body: &Map<String, Value>,
    field: &str,
    errors: &mut Vec<(String, String)>,
) -> TriState<String> {
    match body.get(field) {
        None => TriState::Missing,
        Some(Value::Null) => TriState::Null,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                errors.push((
                    field.to_string(),
                    format!("{field} cannot be empty (use null to clear)"),
                ));
                TriState::Missing
            } else {
                match validate_long_url(trimmed) {
                    Ok(valid) => TriState::Value(valid),
                    Err(e) => {
                        errors.push((field.to_string(), e));
                        TriState::Missing
                    }
                }
            }
        }
        Some(_) => {
            errors.push((field.to_string(), format!("{field} must be a string or null")));
            TriState::Missing
        }
    }
}

/// `PATCH /rest/v{1,2,3}/domains/redirects`
pub async fn set_domain_redirects_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    ShlinkJsonObject(body): ShlinkJsonObject,
) -> Result<Json<NotFoundRedirects>, RestError> {
    let mut errors = Vec::new();
    let authority = if let Some(raw) = body.get("domain").and_then(Value::as_str) {
        let norm = normalize_domain_authority(raw);
        if !shlink_core::short_url::valid_authority(&norm) {
            errors.push(("domain".to_string(), "domain cannot be empty".to_string()));
        }
        norm
    } else {
        errors.push(("domain".to_string(), "domain is required".to_string()));
        String::new()
    };

    let base_patch = parse_redirect_field(&body, "baseUrlRedirect", &mut errors);
    let r404_patch = parse_redirect_field(&body, "regular404Redirect", &mut errors);
    let invalid_patch = parse_redirect_field(&body, "invalidShortUrlRedirect", &mut errors);

    if !errors.is_empty() {
        return Err(RestError(CoreError::validation(errors)));
    }

    let updated = run_db(state.db.clone(), move |db| async move {
        db.domains()
            .patch_redirects(&authority, Some(&api_key), move |current| NotFoundRedirects {
                base_url_redirect: match base_patch {
                    TriState::Missing => current.base_url_redirect,
                    TriState::Null => None,
                    TriState::Value(v) => Some(v),
                },
                regular_404_redirect: match r404_patch {
                    TriState::Missing => current.regular_404_redirect,
                    TriState::Null => None,
                    TriState::Value(v) => Some(v),
                },
                invalid_short_url_redirect: match invalid_patch {
                    TriState::Missing => current.invalid_short_url_redirect,
                    TriState::Null => None,
                    TriState::Value(v) => Some(v),
                },
            })
            .await
    })
    .await?;

    Ok(Json(updated.redirects))
}

/// `GET /rest/v{1,2,3}/domains/{domain}/visits`
pub async fn domain_visits_handler(
    State(state): State<AppState>,
    AuthenticatedApiKey(api_key): AuthenticatedApiKey,
    Path(domain): Path<String>,
    ShlinkQuery(query): ShlinkQuery,
) -> Result<Json<VisitsListResponse<VisitDto>>, RestError> {
    let params = parse_list_visits_params(&query, &state.config.default_domain)?;
    let norm_dom = normalize_domain_authority(&domain);
    let default_auth = normalize_domain_authority(&state.config.default_domain);
    let target_domain = if !default_auth.is_empty() && norm_dom.eq_ignore_ascii_case(&default_auth)
    {
        DEFAULT_AUTHORITY.to_string()
    } else {
        domain
    };
    let (data, pagination) = run_db(state.db.clone(), move |db| async move {
        db.visits().list_domain_visits(&target_domain, &params, Some(&api_key)).await
    })
    .await?;
    Ok(Json(VisitsListResponse { visits: VisitsListInner { data, pagination } }))
}
