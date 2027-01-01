use std::collections::HashMap;
use std::io::Write;

use shlink_core::{AppConfig, ShortUrlIdentifier, ShortUrlStringifier};
use shlink_db::DatabasePool;
use shlink_integrations::{MatomoClient, MatomoVisitData};

use crate::error::CliError;
use crate::io::{CliIo, parse_date_range};

pub async fn run_send_visits<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    since: Option<String>,
    until: Option<String>,
    force: bool,
) -> Result<(), CliError> {
    if !config.matomo.enabled {
        return Err(CliError::Runtime(
            "Matomo integration is not enabled in this Shlink instance".to_string(),
        ));
    }

    let date_range =
        parse_date_range(io.timezone, since.as_deref(), until.as_deref(), "--since", "--until")?;

    if !force && io.is_interactive() {
        let confirmed = io.prompt_confirm(
            "You are about to send existing visits from this Shlink instance to Matomo. Continue?",
            false,
        )?;
        if !confirmed {
            return Err(CliError::Runtime("Operation aborted".to_string()));
        }
    }

    let stringifier = ShortUrlStringifier::from_config(
        &config.default_domain,
        config.is_https_enabled,
        &config.base_path,
    );
    let client = MatomoClient::new(config.matomo.clone(), stringifier)?;

    let mut title_cache: HashMap<(String, Option<String>), Option<String>> = HashMap::new();
    let mut after_id = 0_i64;
    let mut total_success = 0_u64;
    let mut total_failed = 0_u64;

    loop {
        let batch = pool.visits().iterate_visits_in_range(&date_range, after_id, 500).await?;
        if batch.is_empty() {
            break;
        }
        after_id = batch.last().map_or(after_id, |v| v.id);

        let mut payload = Vec::with_capacity(batch.len());
        for v in batch {
            let short_url_title = if let Some(ref sc) = v.short_code {
                let cache_key = (sc.clone(), v.domain.clone());
                if let Some(cached) = title_cache.get(&cache_key) {
                    cached.clone()
                } else {
                    let ident = ShortUrlIdentifier::new(sc.clone(), v.domain.clone());
                    let title =
                        pool.short_urls().find_one(&ident, None).await?.and_then(|su| su.title);
                    title_cache.insert(cache_key, title.clone());
                    title
                }
            } else {
                None
            };

            payload.push(MatomoVisitData {
                visit_type: v.visit_type,
                is_orphan: v.short_code.is_none(),
                short_code: v.short_code,
                domain: v.domain,
                short_url_title,
                visited_url: v.visit.visited_url,
                user_agent: v.visit.user_agent,
                referer: v.visit.referer,
                date: v.visit.date,
                location: v.visit.visit_location,
                ip_address: v.remote_addr,
            });
        }

        let res = client
            .send_visits_batch(payload, |_, outcome| {
                let _ = match outcome {
                    Ok(()) => write!(io.out, "."),
                    Err(_) => write!(io.out, "E"),
                };
            })
            .await;

        total_success += res.successful_visits;
        total_failed += res.failed_visits;
    }

    if total_success + total_failed > 0 {
        writeln!(io.out)?;
    }

    if total_failed > 0 && total_success > 0 {
        writeln!(io.out, "{total_success} visits sent to Matomo. {total_failed} failed.")?;
        Err(CliError::Runtime(format!("Failed sending {total_failed} visit(s) to Matomo")))
    } else if total_failed > 0 {
        Err(CliError::Runtime(format!("Failed to send {total_failed} visits to Matomo.")))
    } else if total_success > 0 {
        writeln!(io.out, "{total_success} visits sent to Matomo.")?;
        Ok(())
    } else {
        writeln!(io.out, "There were no visits matching provided date range.")?;
        Ok(())
    }
}
