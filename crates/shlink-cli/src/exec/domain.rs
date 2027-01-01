use std::io::Write;

use shlink_core::{
    ALL_ITEMS_PER_PAGE, AppConfig, DomainItem, ListVisitsParams, NotFoundRedirects,
    normalize_domain_authority, validate_long_url,
};
use shlink_db::DatabasePool;

use crate::commands::VisitsFormat;
use crate::error::CliError;
use crate::io::{CliIo, VisitRenderRow, parse_date_range};

pub async fn run_list<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    show_redirects: bool,
) -> Result<(), CliError> {
    let db_domains = pool.domains().list_domains(None).await?;
    let mut items = Vec::new();
    if !config.default_domain.is_empty() {
        items.push(DomainItem {
            domain: config.default_domain.clone(),
            is_default: true,
            redirects: config.not_found_redirects.to_redirects(),
        });
    }
    for d in db_domains {
        if d.authority != config.default_domain {
            items.push(DomainItem {
                domain: d.authority,
                is_default: false,
                redirects: d.redirects,
            });
        }
    }

    let headers: Vec<&str> = if show_redirects {
        vec!["Domain", "Is default", "\"Not found\" redirects"]
    } else {
        vec!["Domain", "Is default"]
    };

    let rows = items
        .into_iter()
        .map(|item| {
            let mut row = vec![
                item.domain,
                if item.is_default { "Yes".to_string() } else { "No".to_string() },
            ];
            if show_redirects {
                row.push(format_redirects(&item.redirects));
            }
            row
        })
        .collect();

    io.render_table(&headers, rows, None, None)
}

fn format_redirects(r: &NotFoundRedirects) -> String {
    format!(
        "* Base URL: {}\n* Regular 404: {}\n* Invalid short URL: {}",
        r.base_url_redirect.as_deref().unwrap_or("N/A"),
        r.regular_404_redirect.as_deref().unwrap_or("N/A"),
        r.invalid_short_url_redirect.as_deref().unwrap_or("N/A"),
    )
}

#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
pub async fn run_redirects<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    domain: Option<String>,
    base_url_redirect: Option<String>,
    regular_404_redirect: Option<String>,
    invalid_short_url_redirect: Option<String>,
    clear_base_url_redirect: bool,
    clear_regular_404_redirect: bool,
    clear_invalid_short_url_redirect: bool,
) -> Result<(), CliError> {
    let authority = if let Some(auth) =
        domain.map(|s| normalize_domain_authority(&s)).filter(|s| !s.is_empty())
    {
        auth
    } else {
        if !io.is_interactive() {
            return Err(CliError::InvalidInput("Missing required argument <domain>".to_string()));
        }
        let existing: Vec<String> = pool
            .domains()
            .list_domains(None)
            .await?
            .into_iter()
            .map(|d| d.authority)
            .filter(|a| a != &config.default_domain)
            .collect();
        if existing.is_empty() {
            io.require_or_prompt(
                None,
                "Domain authority for which you want to set specific redirects",
                "domain",
            )?
        } else {
            let mut options = existing;
            options.push("New domain".to_string());
            let idx = io.prompt_select("Select the domain to configure", &options)?;
            if idx == options.len() - 1 {
                io.require_or_prompt(
                    None,
                    "Domain authority for which you want to set specific redirects",
                    "domain",
                )?
            } else {
                options[idx].clone()
            }
        }
    };

    let current = pool
        .domains()
        .find_by_authority(&authority, None)
        .await?
        .map(|d| d.redirects)
        .unwrap_or_default();

    let has_explicit_flags = base_url_redirect.is_some()
        || regular_404_redirect.is_some()
        || invalid_short_url_redirect.is_some()
        || clear_base_url_redirect
        || clear_regular_404_redirect
        || clear_invalid_short_url_redirect;

    let new_redirects = if !has_explicit_flags && io.is_interactive() {
        NotFoundRedirects {
            base_url_redirect: prompt_redirect_field(
                io,
                "URL to redirect to when a user hits this domain's base URL",
                current.base_url_redirect,
            )?,
            regular_404_redirect: prompt_redirect_field(
                io,
                "URL to redirect to when a user hits a not found URL other than an invalid short URL",
                current.regular_404_redirect,
            )?,
            invalid_short_url_redirect: prompt_redirect_field(
                io,
                "URL to redirect to when a user hits an invalid short URL",
                current.invalid_short_url_redirect,
            )?,
        }
    } else {
        NotFoundRedirects {
            base_url_redirect: resolve_redirect_flag(
                current.base_url_redirect,
                base_url_redirect,
                clear_base_url_redirect,
                "--base-url-redirect",
            )?,
            regular_404_redirect: resolve_redirect_flag(
                current.regular_404_redirect,
                regular_404_redirect,
                clear_regular_404_redirect,
                "--regular-404-redirect",
            )?,
            invalid_short_url_redirect: resolve_redirect_flag(
                current.invalid_short_url_redirect,
                invalid_short_url_redirect,
                clear_invalid_short_url_redirect,
                "--invalid-short-url-redirect",
            )?,
        }
    };

    pool.domains().set_redirects(&authority, &new_redirects, None).await?;
    writeln!(io.out, "\"Not found\" redirects properly set for \"{authority}\"")?;
    Ok(())
}

fn resolve_redirect_flag(
    current: Option<String>,
    provided: Option<String>,
    clear: bool,
    flag_name: &str,
) -> Result<Option<String>, CliError> {
    if clear {
        return Ok(None);
    }
    match provided {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                let valid = validate_long_url(trimmed).map_err(|e| {
                    CliError::InvalidInput(format!("Invalid URL for {flag_name}: {e}"))
                })?;
                Ok(Some(valid))
            }
        }
        None => Ok(current),
    }
}

fn prompt_redirect_field<W: Write>(
    io: &CliIo<'_, W>,
    prompt: &str,
    current: Option<String>,
) -> Result<Option<String>, CliError> {
    let Some(curr) = current else {
        let entered = io.prompt_optional_str(&format!("{prompt} (Leave empty for no redirect)"))?;
        if let Some(ref url) = entered {
            validate_long_url(url).map_err(CliError::InvalidInput)?;
        }
        return Ok(entered);
    };

    let choices = vec![
        format!("Keep current one: [{curr}]"),
        "Set new redirect URL".to_string(),
        "Remove redirect".to_string(),
    ];
    let idx = io.prompt_select(prompt, &choices)?;
    match idx {
        0 => Ok(Some(curr)),
        1 => {
            let new_url = io.require_or_prompt(None, "New redirect URL", "url")?;
            validate_long_url(&new_url).map_err(CliError::InvalidInput)?;
            Ok(Some(new_url))
        }
        _ => Ok(None),
    }
}

pub async fn run_visits<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    domain: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    format: VisitsFormat,
) -> Result<(), CliError> {
    let dom =
        io.require_or_prompt(domain, "For what domain do you want to get visits?", "domain")?;
    let date_range = parse_date_range(
        io.timezone,
        start_date.as_deref(),
        end_date.as_deref(),
        "--start-date",
        "--end-date",
    )?;

    let per_page = if format == VisitsFormat::Full { ALL_ITEMS_PER_PAGE } else { 1000 };
    let mut page = 1_u64;
    loop {
        let params = ListVisitsParams {
            page,
            items_per_page: per_page,
            date_range: date_range.clone(),
            exclude_bots: false,
            domain: None,
        };
        let (visits, pagination) = pool.visits().list_domain_visits(&dom, &params, None).await?;
        let rows: Vec<VisitRenderRow> = visits.iter().map(VisitRenderRow::from).collect();
        let page_info = if format == VisitsFormat::Csv {
            None
        } else {
            Some((pagination.current_page, pagination.pages_count))
        };
        io.render_visits(&rows, format, page == 1, page_info)?;
        if page >= pagination.pages_count {
            break;
        }
        page += 1;
    }
    Ok(())
}
