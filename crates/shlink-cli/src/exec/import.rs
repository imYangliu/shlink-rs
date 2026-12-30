use std::io::{Read, Write};

use shlink_core::{AppConfig, ImportSource, ShortUrlStringifier, VisitType, Visitor, hash_api_key};
use shlink_db::{DatabasePool, RecordVisitInput};
use shlink_integrations::{fetch_import_content, parse_import};

use crate::commands::ImportSourceArg;
use crate::error::CliError;
use crate::io::CliIo;

#[allow(clippy::too_many_arguments, clippy::too_many_lines, clippy::fn_params_excessive_bools)]
pub async fn run_import<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    source_arg: ImportSourceArg,
    file: Option<String>,
    url: Option<String>,
    token: Option<String>,
    import_short_codes: bool,
    import_visits: bool,
    import_orphan_visits: bool,
) -> Result<(), CliError> {
    if file.is_some() && url.is_some() {
        return Err(CliError::InvalidInput("Provide either --file or --url, not both".to_string()));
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
    let parsed = parse_import(&source, &raw)?;

    let stringifier = ShortUrlStringifier::from_config(
        &config.default_domain,
        config.is_https_enabled,
        &config.base_path,
    );

    let mut imported_urls = 0_u64;
    let mut skipped_urls = 0_u64;
    let mut imported_visits = 0_u64;
    let mut imported_orphans = 0_u64;

    let mut occurrences = std::collections::HashMap::<String, usize>::new();
    let mut checkpoint = |identity: String| {
        let n = occurrences.entry(identity.clone()).or_default();
        *n += 1;
        hash_api_key(&format!("{identity}:{n}"))
    };
    for mut item in parsed.shlink_urls {
        let keep = import_short_codes && !item.short_code.is_empty();
        if item.short_code.is_empty() {
            item.short_code = format!("generated-{}", hash_api_key(&item.long_url));
        }
        let domain_opt = item.domain.as_deref().map(str::trim).filter(|s| !s.is_empty());

        let existing = if item.short_code.is_empty() {
            None
        } else {
            pool.short_urls()
                .find_by_imported_url(item.source.as_str(), &item.short_code, domain_opt)
                .await?
        };

        let entity = if let Some(found) = existing {
            skipped_urls += 1;
            found
        } else {
            let created = pool
                .short_urls()
                .create_imported_with_code(&item, config.url_shortener.mode, keep)
                .await?;
            imported_urls += 1;
            created
        };
        if import_visits {
            let visited_url = stringifier.stringify(&entity.short_code, entity.domain.as_deref());
            for v in &item.visits {
                let key = checkpoint(format!(
                    "{}:{}",
                    entity.id,
                    serde_json::to_string(v).map_err(|e| CliError::InvalidInput(e.to_string()))?
                ));
                let visitor = Visitor::from_params(
                    &v.user_agent,
                    &v.referer,
                    None,
                    &visited_url,
                    v.location.clone(),
                    Some(&entity.original_url),
                );
                if pool
                    .visits()
                    .import_visit(
                        &RecordVisitInput {
                            short_url_id: Some(entity.id),
                            visit_type: VisitType::Imported,
                            visitor,
                            date: v.date,
                        },
                        &key,
                    )
                    .await?
                {
                    imported_visits += 1;
                }
            }
        }
    }

    if import_orphan_visits && !parsed.orphan_visits.is_empty() {
        for orphan in &parsed.orphan_visits {
            let key = checkpoint(format!(
                "{}:{}",
                source.as_str(),
                serde_json::to_string(orphan).map_err(|e| CliError::InvalidInput(e.to_string()))?
            ));
            let visited_url = orphan.visited_url.as_deref().unwrap_or("");
            let visitor = Visitor::from_params(
                &orphan.user_agent,
                &orphan.referer,
                None,
                visited_url,
                orphan.location.clone(),
                None,
            );
            if pool
                .visits()
                .import_visit(
                    &RecordVisitInput {
                        short_url_id: None,
                        visit_type: orphan.orphan_type.into_visit_type(),
                        visitor,
                        date: orphan.date,
                    },
                    &key,
                )
                .await?
            {
                imported_orphans += 1;
            }
        }
    }

    writeln!(
        io.out,
        "Import completed: {imported_urls} short URL(s) imported, {skipped_urls} skipped, {imported_visits} visit(s) imported, {imported_orphans} orphan visit(s) imported."
    )?;
    Ok(())
}
