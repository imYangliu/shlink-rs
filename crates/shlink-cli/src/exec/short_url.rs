use std::collections::HashMap;
use std::io::Write;

use shlink_core::serde_dates::format_atom;
use shlink_core::{
    ALL_ITEMS_PER_PAGE, AppConfig, CoreError, DEFAULT_AUTHORITY, DEFAULT_SHORT_URLS_ITEMS_PER_PAGE,
    ListShortUrlsParams, ListVisitsParams, Ordering, ShortUrlCreationInput, ShortUrlEdition,
    ShortUrlIdentifier, ShortUrlOrderableField, ShortUrlStringifier, TagsMode, TriState,
    validate_long_url, validate_short_url_creation,
};
use shlink_db::{DatabasePool, DbError};
use shlink_integrations::TitleResolver;

use crate::commands::VisitsFormat;
use crate::error::CliError;
use crate::io::{CliIo, VisitRenderRow, parse_date_range, parse_optional_date};

#[allow(clippy::too_many_arguments)]
pub async fn run_create<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    long_url: Option<String>,
    tags: Vec<String>,
    valid_since: Option<String>,
    valid_until: Option<String>,
    max_visits: Option<u64>,
    title: Option<String>,
    crawlable: bool,
    no_forward_query: bool,
    domain: Option<String>,
    custom_slug: Option<String>,
    short_code_length: Option<usize>,
    path_prefix: Option<String>,
    find_if_exists: bool,
) -> Result<(), CliError> {
    let raw_long_url =
        io.require_or_prompt(long_url, "Which URL do you want to shorten?", "longUrl")?;
    let parsed_valid_since =
        parse_optional_date(io.timezone, valid_since.as_deref(), "--valid-since")?;
    let parsed_valid_until =
        parse_optional_date(io.timezone, valid_until.as_deref(), "--valid-until")?;

    let mut resolved_title = title.filter(|t| !t.trim().is_empty());
    let mut title_was_auto_resolved = false;
    if resolved_title.is_none()
        && config.url_shortener.auto_resolve_titles
        && validate_long_url(&raw_long_url).is_ok()
        && let Ok(resolver) = TitleResolver::new()
        && let Some(fetched) = resolver.resolve_title(&raw_long_url).await
    {
        resolved_title = Some(fetched);
        title_was_auto_resolved = true;
    }

    let input = ShortUrlCreationInput {
        long_url: raw_long_url,
        valid_since: parsed_valid_since,
        valid_until: parsed_valid_until,
        max_visits,
        tags,
        title: resolved_title,
        title_was_auto_resolved,
        crawlable,
        forward_query: !no_forward_query,
        custom_slug,
        path_prefix,
        find_if_exists,
        domain,
        short_code_length,
        author_api_key_id: None,
    };

    let creation = validate_short_url_creation(input, &config.url_shortener)?;
    let entity = pool.short_urls().create(&creation, None).await?;
    let stringifier = ShortUrlStringifier::from_config(
        &config.default_domain,
        config.is_https_enabled,
        &config.base_path,
    );
    let short_url = stringifier.stringify(&entity.short_code, entity.domain.as_deref());

    writeln!(io.out, "Processed long URL: {}", entity.original_url)?;
    writeln!(io.out, "Generated short URL: {short_url}")?;
    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
pub async fn run_edit<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    short_code: Option<String>,
    domain: Option<String>,
    long_url: Option<String>,
    tags: Option<Vec<String>>,
    clear_tags: bool,
    valid_since: Option<String>,
    clear_valid_since: bool,
    valid_until: Option<String>,
    clear_valid_until: bool,
    max_visits: Option<u64>,
    clear_max_visits: bool,
    title: Option<String>,
    clear_title: bool,
    crawlable: bool,
    no_crawlable: bool,
    no_forward_query: bool,
    forward_query: bool,
) -> Result<(), CliError> {
    let code =
        io.require_or_prompt(short_code, "Which short code do you want to edit?", "shortCode")?;
    let identifier = ShortUrlIdentifier::new(code, domain);

    let validated_long_url = match long_url {
        Some(raw) => Some(validate_long_url(&raw).map_err(CliError::InvalidInput)?),
        None => None,
    };

    let tri_valid_since = if clear_valid_since {
        TriState::Null
    } else if let Some(dt) =
        parse_optional_date(io.timezone, valid_since.as_deref(), "--valid-since")?
    {
        TriState::Value(dt)
    } else {
        TriState::Missing
    };

    let tri_valid_until = if clear_valid_until {
        TriState::Null
    } else if let Some(dt) =
        parse_optional_date(io.timezone, valid_until.as_deref(), "--valid-until")?
    {
        TriState::Value(dt)
    } else {
        TriState::Missing
    };

    let tri_max_visits = if clear_max_visits {
        TriState::Null
    } else if let Some(mv) = max_visits {
        i32::try_from(mv)
            .map_err(|_| CliError::InvalidInput("--max-visits must be in 0..=2147483647".into()))?;
        TriState::Value(mv)
    } else {
        TriState::Missing
    };

    let tri_title = if clear_title {
        TriState::Null
    } else if let Some(t) = title {
        TriState::Value(t)
    } else {
        TriState::Missing
    };

    let resolved_tags = if clear_tags { Some(Vec::new()) } else { tags };
    let resolved_crawlable = if crawlable {
        Some(true)
    } else if no_crawlable {
        Some(false)
    } else {
        None
    };
    let resolved_forward_query = if no_forward_query {
        Some(false)
    } else if forward_query {
        Some(true)
    } else {
        None
    };

    let mut edition = ShortUrlEdition {
        long_url: validated_long_url,
        valid_since: tri_valid_since,
        valid_until: tri_valid_until,
        max_visits: tri_max_visits,
        tags: resolved_tags,
        title: tri_title,
        title_was_auto_resolved: false,
        crawlable: resolved_crawlable,
        forward_query: resolved_forward_query,
    };

    if config.url_shortener.auto_resolve_titles
        && edition.long_url.is_some()
        && !edition.title.is_provided()
        && let Some(current) = pool.short_urls().find_one(&identifier, None).await?
        && let Ok(resolver) = TitleResolver::new()
    {
        resolver
            .refresh_edition(
                &mut edition,
                &current.original_url,
                current.title.is_some() && !current.title_was_auto_resolved,
            )
            .await;
    }
    let updated = pool.short_urls().update(&identifier, &edition, None).await?;
    let stringifier = ShortUrlStringifier::from_config(
        &config.default_domain,
        config.is_https_enabled,
        &config.base_path,
    );
    let short_url = stringifier.stringify(&updated.short_code, updated.domain.as_deref());
    writeln!(io.out, "Short URL \"{short_url}\" properly edited")?;
    Ok(())
}

pub async fn run_resolve<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    short_code: Option<String>,
    domain: Option<String>,
) -> Result<(), CliError> {
    let code =
        io.require_or_prompt(short_code, "Which short code do you want to resolve?", "shortCode")?;
    let identifier = ShortUrlIdentifier::new(code.clone(), domain.clone());
    let entity = pool
        .short_urls()
        .find_one(&identifier, None)
        .await?
        .ok_or(CoreError::ShortUrlNotFound { short_code: code, domain })?;

    writeln!(io.out, "Long URL: {}", entity.original_url)?;
    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines, clippy::fn_params_excessive_bools)]
pub async fn run_list<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    page: u64,
    all: bool,
    start_date: Option<String>,
    end_date: Option<String>,
    search_term: Option<String>,
    domain: Option<String>,
    tags: Vec<String>,
    tags_all: bool,
    exclude_tags: Vec<String>,
    exclude_tags_all: bool,
    exclude_max_visits_reached: bool,
    exclude_past_valid_until: bool,
    order_by: Option<String>,
    api_key_name: Option<String>,
    show_tags: bool,
    show_domain: bool,
    show_api_key: bool,
) -> Result<(), CliError> {
    let date_range = parse_date_range(
        io.timezone,
        start_date.as_deref(),
        end_date.as_deref(),
        "--start-date",
        "--end-date",
    )?;
    let parsed_order = Ordering::<ShortUrlOrderableField>::from_optional_str(order_by.as_deref());
    if let Some(raw) = order_by.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && parsed_order.field.is_none()
    {
        return Err(CliError::InvalidInput(format!("Invalid --order-by value: '{raw}'")));
    }

    let api_key_names: HashMap<i64, String> = if show_api_key {
        pool.api_keys()
            .list(false)
            .await?
            .into_iter()
            .filter_map(|k| k.name.map(|n| (k.id, n)))
            .collect()
    } else {
        HashMap::new()
    };

    let stringifier = ShortUrlStringifier::from_config(
        &config.default_domain,
        config.is_https_enabled,
        &config.base_path,
    );

    let mut headers =
        vec!["Short Code", "Title", "Short URL", "Long URL", "Date created", "Visits count"];
    if show_tags {
        headers.push("Tags");
    }
    if show_domain {
        headers.push("Domain");
    }
    if show_api_key {
        headers.push("API Key Name");
    }

    let mut current_page = page.max(1);
    loop {
        let params = ListShortUrlsParams {
            page: current_page,
            items_per_page: if all {
                ALL_ITEMS_PER_PAGE
            } else {
                DEFAULT_SHORT_URLS_ITEMS_PER_PAGE
            },
            search_term: search_term.clone(),
            tags: tags.clone(),
            tags_mode: if tags_all { TagsMode::All } else { TagsMode::Any },
            exclude_tags: exclude_tags.clone(),
            exclude_tags_mode: if exclude_tags_all { TagsMode::All } else { TagsMode::Any },
            order_by: parsed_order.clone(),
            date_range: date_range.clone(),
            exclude_max_visits_reached,
            exclude_past_valid_until,
            domain: domain.clone(),
            api_key_name: api_key_name.clone(),
        };

        let (entities, pagination) = pool
            .short_urls()
            .list_with_default_domain(&params, None, &config.default_domain)
            .await?;
        let rows: Vec<Vec<String>> = entities
            .into_iter()
            .map(|su| {
                let short_url = stringifier.stringify(&su.short_code, su.domain.as_deref());
                let mut row = vec![
                    su.short_code,
                    su.title.unwrap_or_default(),
                    short_url,
                    su.original_url,
                    format_atom(&su.date_created),
                    su.visits_summary.total.to_string(),
                ];
                if show_tags {
                    row.push(su.tags.join(", "));
                }
                if show_domain {
                    row.push(su.domain.unwrap_or_else(|| DEFAULT_AUTHORITY.to_string()));
                }
                if show_api_key {
                    let ak_name = su
                        .author_api_key_id
                        .and_then(|id| api_key_names.get(&id))
                        .cloned()
                        .unwrap_or_default();
                    row.push(ak_name);
                }
                row
            })
            .collect();

        let footer = if all {
            None
        } else {
            Some(format!("Page {} of {}", pagination.current_page, pagination.pages_count))
        };

        io.render_table(&headers, rows, None, footer.as_deref())?;

        if all || current_page >= pagination.pages_count || !io.is_interactive() {
            break;
        }
        current_page += 1;
        let cont = io.prompt_confirm(&format!("Continue with page {current_page}?"), false)?;
        if !cont {
            break;
        }
    }

    writeln!(io.out, "Short URLs properly listed")?;
    Ok(())
}

pub async fn run_delete<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    short_code: Option<String>,
    domain: Option<String>,
    ignore_threshold: bool,
) -> Result<(), CliError> {
    let code =
        io.require_or_prompt(short_code, "Which short code do you want to delete?", "shortCode")?;
    let identifier = ShortUrlIdentifier::new(code.clone(), domain);

    match pool
        .short_urls()
        .delete(&identifier, ignore_threshold, config.delete_short_urls, None)
        .await
    {
        Ok(()) => {
            writeln!(io.out, "Short URL with short code \"{code}\" successfully deleted.")?;
            Ok(())
        }
        Err(DbError::Core(err @ CoreError::DeleteShortUrlThreshold { .. }))
            if io.is_interactive() =>
        {
            writeln!(io.out, "{err}")?;
            if io.prompt_confirm("Do you want to delete it anyway?", false)? {
                pool.short_urls().delete(&identifier, true, config.delete_short_urls, None).await?;
                writeln!(io.out, "Short URL with short code \"{code}\" successfully deleted.")?;
                Ok(())
            } else {
                Err(CliError::Runtime("Short URL was not deleted.".to_string()))
            }
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn run_delete_expired<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    evaluate_max_visits: bool,
    force: bool,
    dry_run: bool,
) -> Result<(), CliError> {
    if !force && !dry_run && io.is_interactive() {
        let confirmed = io.prompt_confirm(
            "You are about to delete expired short URLs and their visits. Continue?",
            false,
        )?;
        if !confirmed {
            return Err(CliError::Runtime("Operation aborted".to_string()));
        }
    }

    let count = pool.short_urls().delete_expired(evaluate_max_visits, dry_run).await?;
    if dry_run {
        writeln!(io.out, "There are {count} expired short URLs matching provided conditions")?;
    } else {
        writeln!(io.out, "{count} expired short URLs have been deleted")?;
    }
    Ok(())
}

pub async fn run_visits<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    short_code: Option<String>,
    domain: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    format: VisitsFormat,
) -> Result<(), CliError> {
    let code =
        io.require_or_prompt(short_code, "Which short code do you want to use?", "shortCode")?;
    let date_range = parse_date_range(
        io.timezone,
        start_date.as_deref(),
        end_date.as_deref(),
        "--start-date",
        "--end-date",
    )?;
    let identifier = ShortUrlIdentifier::new(code, domain);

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
        let (visits, pagination) =
            pool.visits().list_short_url_visits(&identifier, &params, None).await?;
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

pub async fn run_visits_delete<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    short_code: Option<String>,
    domain: Option<String>,
    force: bool,
) -> Result<(), CliError> {
    let code = io.require_or_prompt(
        short_code,
        "Which short code's visits do you want to delete?",
        "shortCode",
    )?;
    if !force && io.is_interactive() {
        let confirmed = io.prompt_confirm(
            "You are about to delete all visits for a short URL. This operation cannot be undone. Continue?",
            false,
        )?;
        if !confirmed {
            return Err(CliError::Runtime("Operation aborted".to_string()));
        }
    }

    let identifier = ShortUrlIdentifier::new(code, domain);
    let deleted = pool.visits().delete_short_url_visits(&identifier, None).await?;
    writeln!(io.out, "Successfully deleted {deleted} visits")?;
    Ok(())
}
