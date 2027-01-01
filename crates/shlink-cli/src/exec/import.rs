use std::collections::HashMap;
use std::io::{Read, Write};

use shlink_core::{
    AppConfig, ImportSource, ImportedDomainRedirects, ImportedOrphanVisit, ImportedShortUrl,
    ImportedVisit, NotFoundRedirects, ShortUrlEntity, ShortUrlStringifier, VisitType, Visitor,
    hash_api_key, normalize_domain_authority,
};
use shlink_db::{DatabasePool, RecordVisitInput};
use shlink_integrations::{
    ShlinkRestImportClient, fetch_import_content, importers::parse_import_in_zone,
};

use crate::commands::ImportSourceArg;
use crate::error::CliError;
use crate::io::CliIo;

const LIVE_SHORT_URLS_PAGE_SIZE: u64 = 200;
const LIVE_VISITS_PAGE_SIZE: u64 = 2000;

#[allow(clippy::too_many_arguments, clippy::too_many_lines, clippy::fn_params_excessive_bools)]
pub async fn run_import<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    source_arg: ImportSourceArg,
    file: Option<String>,
    url: Option<String>,
    token: Option<String>,
    api_key: Option<String>,
    import_short_codes: bool,
    import_visits: bool,
    import_orphan_visits: bool,
) -> Result<(), CliError> {
    if file.is_some() && url.is_some() {
        return Err(CliError::InvalidInput("Provide either --file or --url, not both".to_string()));
    }
    if api_key.is_some() && !matches!(source_arg, ImportSourceArg::Shlink) {
        return Err(CliError::InvalidInput(
            "--api-key is only supported with the 'shlink' import source".to_string(),
        ));
    }

    let stringifier = ShortUrlStringifier::from_config(
        &config.default_domain,
        config.is_https_enabled,
        &config.base_path,
    );

    if matches!(source_arg, ImportSourceArg::Shlink)
        && let Some(ref remote_url) = url
    {
        if let Some(ref key) = api_key {
            let trimmed_key = key.trim();
            if trimmed_key.is_empty() {
                return Err(CliError::InvalidInput("--api-key cannot be empty".to_string()));
            }
            let client = ShlinkRestImportClient::new(remote_url, trimmed_key)?
                .with_timezone(config.server.timezone);
            return run_live_shlink_import(
                pool,
                config,
                io,
                &client,
                &stringifier,
                import_short_codes,
                import_visits,
                import_orphan_visits,
            )
            .await;
        }
        if let Some(ref tok) = token {
            let client =
                ShlinkRestImportClient::new(remote_url, tok)?.with_timezone(config.server.timezone);
            if client.probe_is_shlink_api().await {
                return run_live_shlink_import(
                    pool,
                    config,
                    io,
                    &client,
                    &stringifier,
                    import_short_codes,
                    import_visits,
                    import_orphan_visits,
                )
                .await;
            }
        }
    }

    let raw = if let Some(path) = file {
        tokio::fs::read_to_string(&path).await.map_err(|e| {
            CliError::InvalidInput(format!("Failed reading import file '{path}': {e}"))
        })?
    } else if let Some(remote_url) = url {
        fetch_import_content(&remote_url, token.as_deref()).await?
    } else if !io.is_interactive() {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        if buf.trim().is_empty() {
            return Err(CliError::InvalidInput(
                "No import data provided; pass --file <PATH> or --url <URL>".to_string(),
            ));
        }
        buf
    } else {
        return Err(CliError::InvalidInput("Provide --file <PATH> or --url <URL>".to_string()));
    };

    let source: ImportSource = source_arg.into();
    let parsed = parse_import_in_zone(&source, &raw, config.server.timezone)?;

    apply_domain_redirects(pool, &parsed.domains).await?;

    let mut imported_urls = 0_u64;
    let mut skipped_urls = 0_u64;
    let mut imported_visits = 0_u64;
    let mut imported_orphans = 0_u64;
    let mut occurrences = HashMap::<String, usize>::new();

    for mut item in parsed.shlink_urls {
        normalize_item_domain(&mut item, &config.default_domain);
        let (entity, created) =
            upsert_imported_short_url(pool, config, &mut item, import_short_codes, true).await?;
        if created {
            imported_urls += 1;
        } else {
            skipped_urls += 1;
        }
        if import_visits && !item.visits.is_empty() {
            let batch =
                build_short_url_visit_batch(&entity, &stringifier, &item.visits, &mut occurrences)?;
            imported_visits += pool.visits().import_visits_batch(&batch).await?;
        }
    }

    if import_orphan_visits && !parsed.orphan_visits.is_empty() {
        let batch =
            build_orphan_visit_batch(source.as_str(), &parsed.orphan_visits, &mut occurrences)?;
        imported_orphans += pool.visits().import_visits_batch(&batch).await?;
    }

    writeln!(
        io.out,
        "Import completed: {imported_urls} short URL(s) imported, {skipped_urls} skipped, {imported_visits} visit(s) imported, {imported_orphans} orphan visit(s) imported."
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines, clippy::fn_params_excessive_bools)]
async fn run_live_shlink_import<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    client: &ShlinkRestImportClient,
    stringifier: &ShortUrlStringifier,
    import_short_codes: bool,
    import_visits: bool,
    import_orphan_visits: bool,
) -> Result<(), CliError> {
    let domains = client.fetch_domains().await?;
    apply_domain_redirects(pool, &domains).await?;

    let mut imported_urls = 0_u64;
    let mut skipped_urls = 0_u64;
    let mut imported_visits = 0_u64;
    let mut imported_orphans = 0_u64;
    let mut occurrences = HashMap::<String, usize>::new();

    let mut page = 1_u64;
    loop {
        let (live_items, pages_count) =
            client.fetch_short_urls_page(page, LIVE_SHORT_URLS_PAGE_SIZE).await?;
        for live in live_items {
            let mut item = live.short_url;
            let raw_domain = item.domain.clone();
            normalize_item_domain(&mut item, &config.default_domain);
            let mut sync_rules = true;
            if live.has_redirect_rules != Some(false) && item.redirect_rules.is_empty() {
                if let Some(rules) =
                    client.fetch_available_rules(&item.short_code, raw_domain.as_deref()).await?
                {
                    item.redirect_rules = rules;
                } else {
                    sync_rules = false;
                }
            }
            let orig_short_code = item.short_code.clone();
            let (entity, created) =
                upsert_imported_short_url(pool, config, &mut item, import_short_codes, sync_rules)
                    .await?;
            if created {
                imported_urls += 1;
            } else {
                skipped_urls += 1;
            }

            if import_visits && live.expected_visits != Some(0) {
                let (mut first_page, total_pages) = client
                    .fetch_short_url_visits_page(
                        &orig_short_code,
                        raw_domain.as_deref(),
                        1,
                        LIVE_VISITS_PAGE_SIZE,
                    )
                    .await?;
                if total_pages > 1 {
                    for p in (2..=total_pages).rev() {
                        let (mut page_items, _) = client
                            .fetch_short_url_visits_page(
                                &orig_short_code,
                                raw_domain.as_deref(),
                                p,
                                LIVE_VISITS_PAGE_SIZE,
                            )
                            .await?;
                        // Reverse newest-first API pages so imported visits keep chronological order.
                        page_items.reverse();
                        let batch = build_short_url_visit_batch(
                            &entity,
                            stringifier,
                            &page_items,
                            &mut occurrences,
                        )?;
                        imported_visits += pool.visits().import_visits_batch(&batch).await?;
                    }
                }
                first_page.reverse();
                let batch = build_short_url_visit_batch(
                    &entity,
                    stringifier,
                    &first_page,
                    &mut occurrences,
                )?;
                imported_visits += pool.visits().import_visits_batch(&batch).await?;
            }
        }
        if page >= pages_count {
            break;
        }
        page += 1;
    }

    if import_orphan_visits {
        let (mut first_page, total_pages) =
            client.fetch_orphan_visits_page(1, LIVE_VISITS_PAGE_SIZE).await?;
        if total_pages > 1 {
            let mut processed_pages = 0_u64;
            for p in (2..=total_pages).rev() {
                let (mut page_items, _) =
                    client.fetch_orphan_visits_page(p, LIVE_VISITS_PAGE_SIZE).await?;
                page_items.reverse();
                let batch = build_orphan_visit_batch("shlink", &page_items, &mut occurrences)?;
                imported_orphans += pool.visits().import_visits_batch(&batch).await?;
                processed_pages += 1;
                if processed_pages.is_multiple_of(25) {
                    writeln!(
                        io.out,
                        "Imported {imported_orphans} orphan visit(s) ({processed_pages}/{total_pages} pages)..."
                    )?;
                }
            }
        }
        first_page.reverse();
        let batch = build_orphan_visit_batch("shlink", &first_page, &mut occurrences)?;
        imported_orphans += pool.visits().import_visits_batch(&batch).await?;
    }

    writeln!(
        io.out,
        "Import completed: {imported_urls} short URL(s) imported, {skipped_urls} skipped, {imported_visits} visit(s) imported, {imported_orphans} orphan visit(s) imported."
    )?;
    Ok(())
}

fn normalize_item_domain(item: &mut ImportedShortUrl, default_domain: &str) {
    let default_norm = normalize_domain_authority(default_domain);
    item.domain = item.domain.as_deref().and_then(|raw| {
        let norm = normalize_domain_authority(raw);
        if norm.is_empty() || (!default_norm.is_empty() && norm.eq_ignore_ascii_case(&default_norm))
        {
            None
        } else {
            Some(norm)
        }
    });
}

async fn apply_domain_redirects(
    pool: &DatabasePool,
    domains: &[ImportedDomainRedirects],
) -> Result<(), CliError> {
    for dom in domains {
        if dom.base_url_redirect.is_none()
            && dom.regular_404_redirect.is_none()
            && dom.invalid_short_url_redirect.is_none()
        {
            continue;
        }
        let auth = normalize_domain_authority(&dom.domain);
        if auth.is_empty() {
            continue;
        }
        pool.domains()
            .patch_redirects(&auth, None, |current| NotFoundRedirects {
                base_url_redirect: current
                    .base_url_redirect
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| dom.base_url_redirect.clone()),
                regular_404_redirect: current
                    .regular_404_redirect
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| dom.regular_404_redirect.clone()),
                invalid_short_url_redirect: current
                    .invalid_short_url_redirect
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| dom.invalid_short_url_redirect.clone()),
            })
            .await?;
    }
    Ok(())
}

async fn upsert_imported_short_url(
    pool: &DatabasePool,
    config: &AppConfig,
    item: &mut ImportedShortUrl,
    import_short_codes: bool,
    sync_rules: bool,
) -> Result<(ShortUrlEntity, bool), CliError> {
    let keep = import_short_codes && !item.short_code.is_empty();
    if item.short_code.is_empty() {
        item.short_code = format!("generated-{}", hash_api_key(&item.long_url));
    }
    let domain_opt = item.domain.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let existing = pool
        .short_urls()
        .find_by_imported_url(item.source.as_str(), &item.short_code, domain_opt)
        .await?;

    if let Some(found) = existing {
        if sync_rules && item.source == ImportSource::Shlink {
            pool.redirect_rules().set_rules(found.id, &item.rules_for_update()).await?;
        }
        Ok((found, false))
    } else {
        let created = pool
            .short_urls()
            .create_imported_with_code(item, config.url_shortener.mode, keep)
            .await?;
        Ok((created, true))
    }
}

fn next_checkpoint(occurrences: &mut HashMap<String, usize>, identity: &str) -> String {
    let n = occurrences.entry(identity.to_string()).or_default();
    *n += 1;
    hash_api_key(&format!("{identity}:{n}"))
}

fn build_short_url_visit_batch(
    entity: &ShortUrlEntity,
    stringifier: &ShortUrlStringifier,
    visits: &[ImportedVisit],
    occurrences: &mut HashMap<String, usize>,
) -> Result<Vec<(RecordVisitInput, String)>, CliError> {
    let default_visited_url = stringifier.stringify(&entity.short_code, entity.domain.as_deref());
    let mut batch = Vec::with_capacity(visits.len());
    for v in visits {
        let key = next_checkpoint(
            occurrences,
            &format!(
                "{}:{}",
                entity.id,
                serde_json::to_string(v).map_err(|e| CliError::InvalidInput(e.to_string()))?
            ),
        );
        let visited_url =
            v.visited_url.as_deref().filter(|s| !s.is_empty()).unwrap_or(&default_visited_url);
        let redirect_url = v
            .redirect_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(Some(entity.original_url.as_str()));
        let mut visitor = Visitor::from_params(
            &v.user_agent,
            &v.referer,
            None,
            visited_url,
            v.location.clone(),
            redirect_url,
        );
        if let Some(pb) = v.potential_bot {
            visitor.potential_bot = pb;
        }
        batch.push((
            RecordVisitInput {
                short_url_id: Some(entity.id),
                visit_type: VisitType::Imported,
                visitor,
                date: v.date,
            },
            key,
        ));
    }
    Ok(batch)
}

fn build_orphan_visit_batch(
    source_name: &str,
    orphans: &[ImportedOrphanVisit],
    occurrences: &mut HashMap<String, usize>,
) -> Result<Vec<(RecordVisitInput, String)>, CliError> {
    let mut batch = Vec::with_capacity(orphans.len());
    for orphan in orphans {
        let key = next_checkpoint(
            occurrences,
            &format!(
                "{source_name}:{}",
                serde_json::to_string(orphan).map_err(|e| CliError::InvalidInput(e.to_string()))?
            ),
        );
        let visited_url = orphan.visited_url.as_deref().unwrap_or("");
        let mut visitor = Visitor::from_params(
            &orphan.user_agent,
            &orphan.referer,
            None,
            visited_url,
            orphan.location.clone(),
            orphan.redirect_url.as_deref(),
        );
        if let Some(pb) = orphan.potential_bot {
            visitor.potential_bot = pb;
        }
        batch.push((
            RecordVisitInput {
                short_url_id: None,
                visit_type: orphan.orphan_type.into_visit_type(),
                visitor,
                date: orphan.date,
            },
            key,
        ));
    }
    Ok(batch)
}
