use std::io::Write;
use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use shlink_core::{
    ALL_ITEMS_PER_PAGE, AppConfig, LOCALHOST_IPV4, LOCALHOST_IPV6, ListOrphanVisitsParams,
    ListVisitsParams, VisitLocationDto,
};
use shlink_db::DatabasePool;
use shlink_integrations::{
    GeoIpReader, GeoLiteDownloader, GeoLiteUpdateDecision, RedisClient,
    evaluate_geolite_update_decision,
};

use crate::commands::{OrphanVisitTypeArg, VisitsFormat};
use crate::error::CliError;
use crate::io::{CliIo, VisitRenderRow, parse_date_range};

#[allow(clippy::too_many_arguments)]
pub async fn run_orphan<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    domain: Option<String>,
    visit_type: Option<OrphanVisitTypeArg>,
    start_date: Option<String>,
    end_date: Option<String>,
    format: VisitsFormat,
) -> Result<(), CliError> {
    let date_range =
        parse_date_range(start_date.as_deref(), end_date.as_deref(), "--start-date", "--end-date")?;
    let orphan_type = visit_type.map(Into::into);
    let per_page = if format == VisitsFormat::Full { ALL_ITEMS_PER_PAGE } else { 1000 };
    let mut page = 1_u64;

    loop {
        let params = ListOrphanVisitsParams {
            base: ListVisitsParams {
                page,
                items_per_page: per_page,
                date_range: date_range.clone(),
                exclude_bots: false,
                domain: domain.clone(),
            },
            orphan_type,
        };
        let (visits, pagination) =
            pool.visits().list_orphan_visits(&params, &config.default_domain, None).await?;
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

pub async fn run_non_orphan<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    domain: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    format: VisitsFormat,
) -> Result<(), CliError> {
    let date_range =
        parse_date_range(start_date.as_deref(), end_date.as_deref(), "--start-date", "--end-date")?;
    let per_page = if format == VisitsFormat::Full { ALL_ITEMS_PER_PAGE } else { 1000 };
    let mut page = 1_u64;

    loop {
        let params = ListVisitsParams {
            page,
            items_per_page: per_page,
            date_range: date_range.clone(),
            exclude_bots: false,
            domain: domain.clone(),
        };
        let (visits, pagination) = pool.visits().list_non_orphan_visits(&params, None).await?;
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

pub async fn run_orphan_delete<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    force: bool,
) -> Result<(), CliError> {
    if !force && io.is_interactive() {
        let confirmed = io.prompt_confirm(
            "You are about to delete all orphan visits. This operation cannot be undone. Continue?",
            false,
        )?;
        if !confirmed {
            return Err(CliError::Runtime("Operation aborted".to_string()));
        }
    }

    let deleted = pool.visits().delete_orphan_visits().await?;
    writeln!(io.out, "Successfully deleted {deleted} visits")?;
    Ok(())
}

pub async fn run_download_db<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
) -> Result<(), CliError> {
    match download_db_inner(pool, config, io).await? {
        GeoDownloadStatus::UpToDate | GeoDownloadStatus::Downloaded => Ok(()),
        GeoDownloadStatus::LicenseMissing => Err(CliError::Runtime(
            "It was not possible to download GeoLite2 db, because a license key was not provided."
                .to_string(),
        )),
        GeoDownloadStatus::Cooldown => Err(CliError::Runtime(
            "Max consecutive errors reached. Cannot retry GeoLite2 download for 2 days."
                .to_string(),
        )),
        GeoDownloadStatus::InProgress => {
            Err(CliError::Runtime("A GeoLite2 db download is already in progress.".to_string()))
        }
    }
}

enum GeoDownloadStatus {
    UpToDate,
    Downloaded,
    LicenseMissing,
    Cooldown,
    InProgress,
}

async fn download_db_inner<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
) -> Result<GeoDownloadStatus, CliError> {
    let db_path = Path::new(&config.geolite.db_path);
    let fs_id = config.geolite.db_path.clone();
    let recent = pool.geolocation_updates().recent_updates(&fs_id, 15).await?;
    let decision = evaluate_geolite_update_decision(
        &recent,
        db_path.is_file(),
        config.geolite.license_key.as_deref(),
        Utc::now(),
    );

    match decision {
        GeoLiteUpdateDecision::UpToDate => {
            writeln!(io.out, "GeoLite2 db file is up to date.")?;
            Ok(GeoDownloadStatus::UpToDate)
        }
        GeoLiteUpdateDecision::UpdateInProgress => Ok(GeoDownloadStatus::InProgress),
        GeoLiteUpdateDecision::MaxErrorsCooldown => Ok(GeoDownloadStatus::Cooldown),
        GeoLiteUpdateDecision::LicenseMissing => Ok(GeoDownloadStatus::LicenseMissing),
        GeoLiteUpdateDecision::DownloadRequired { older_db_exists, reason } => {
            let license_key = config.geolite.license_key.as_deref().unwrap_or("");
            let downloader = GeoLiteDownloader::new()?;
            let redis_lock = acquire_geolite_redis_lock(config).await;
            if config.redis.is_enabled() && redis_lock.is_none() {
                return Ok(GeoDownloadStatus::InProgress);
            }

            writeln!(
                io.out,
                "{} GeoLite2 db file...",
                if older_db_exists { "Updating" } else { "Downloading" }
            )?;

            let update = match pool.geolocation_updates().insert_started(&reason, &fs_id).await {
                Ok(u) => u,
                Err(err) => {
                    release_geolite_redis_lock(redis_lock).await;
                    return Err(err.into());
                }
            };
            let dl_res = downloader.download_to_path(license_key, db_path).await;

            release_geolite_redis_lock(redis_lock).await;

            match dl_res {
                Ok(()) => {
                    pool.geolocation_updates().finish_success(update.id).await?;
                    writeln!(io.out, "GeoLite2 db file properly downloaded.")?;
                    Ok(GeoDownloadStatus::Downloaded)
                }
                Err(e) => {
                    let _ =
                        pool.geolocation_updates().finish_error(update.id, &e.to_string()).await;
                    Err(e.into())
                }
            }
        }
    }
}

async fn acquire_geolite_redis_lock(config: &AppConfig) -> Option<(RedisClient, String)> {
    if !config.redis.is_enabled() {
        return None;
    }
    let client = RedisClient::new(config.redis.clone()).ok()?;
    match client.acquire_lock("geolite-db-download", Duration::from_secs(120)).await {
        Ok(Some(token)) => Some((client, token)),
        _ => None,
    }
}

async fn release_geolite_redis_lock(lock: Option<(RedisClient, String)>) {
    if let Some((client, token)) = lock {
        let _ = client.release_lock("geolite-db-download", &token).await;
    }
}

pub async fn run_locate<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    retry: bool,
    all: bool,
    force: bool,
) -> Result<(), CliError> {
    if all && !retry {
        writeln!(
            io.out,
            "The --all flag has no effect on its own. Provide it together with --retry."
        )?;
    }

    if all && retry && !force && io.is_interactive() {
        let confirmed =
            io.prompt_confirm("You are about to re-locate all existing visits. Continue?", false)?;
        if !confirmed {
            return Err(CliError::Runtime("Execution aborted".to_string()));
        }
    }

    let db_path = Path::new(&config.geolite.db_path);
    if !config.geolite.skip_initial_download {
        match download_db_inner(pool, config, io).await {
            Ok(GeoDownloadStatus::UpToDate | GeoDownloadStatus::Downloaded) => {}
            Ok(_) if db_path.is_file() => {}
            Ok(_) => {
                return Err(CliError::Runtime(
                    "It is not possible to locate visits without a GeoLite2 db file.".to_string(),
                ));
            }
            Err(e) if db_path.is_file() => {
                writeln!(
                    io.out,
                    "Warning: GeoLite2 update failed ({e}); using existing database."
                )?;
            }
            Err(e) => return Err(e),
        }
    }

    let reader = GeoIpReader::from_file(db_path)?;
    let empty_loc = VisitLocationDto::new(
        String::new(),
        String::new(),
        String::new(),
        0.0,
        0.0,
        String::new(),
        String::new(),
    );

    let mut after_id = 0_i64;
    let mut located_count = 0_u64;
    let mut ignored_count = 0_u64;

    loop {
        let batch = pool.visits().find_unlocated_visits(retry, all, after_id, 500).await?;
        if batch.is_empty() {
            break;
        }

        for visit in batch {
            after_id = after_id.max(visit.id);
            let Some(ref ip) = visit.remote_addr else {
                pool.visits().set_visit_location(visit.id, &empty_loc).await?;
                ignored_count += 1;
                continue;
            };
            let trimmed = ip.trim();
            if trimmed.is_empty() || trimmed == LOCALHOST_IPV4 || trimmed == LOCALHOST_IPV6 {
                pool.visits().set_visit_location(visit.id, &empty_loc).await?;
                ignored_count += 1;
                continue;
            }

            if let Ok(Some(loc)) = reader.resolve_ip_str(trimmed) {
                pool.visits().set_visit_location(visit.id, &loc).await?;
                located_count += 1;
            } else {
                pool.visits().set_visit_location(visit.id, &empty_loc).await?;
                ignored_count += 1;
            }
        }
    }

    writeln!(
        io.out,
        "Finished locating visits ({located_count} located, {ignored_count} unlocatable/ignored)"
    )?;
    Ok(())
}
