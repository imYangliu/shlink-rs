use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use shlink_integrations::{
    GeoIpReader, GeoLiteDownloader, GeoLiteUpdateDecision, evaluate_geolite_update_decision,
};
use shlink_rest::AppState;
use shlink_rest::db_exec::run_db;
use tracing::{debug, info, warn};

const GEOLITE_LOCK_KEY: &str = "geolite-db-download";
const GEOLITE_LOCK_TTL: Duration = Duration::from_secs(120);

const DAY: Duration = Duration::from_hours(24);

async fn needs_refresh(path: &Path) -> bool {
    match tokio::fs::metadata(path).await {
        Ok(meta) => {
            meta.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > DAY * 30)
        }
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Check on startup and daily without blocking HTTP requests.
pub fn spawn_geolite_updates(state: AppState) {
    let Some(license_key) = state
        .config
        .geolite
        .license_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string)
    else {
        return;
    };

    if state.config.geolite.skip_initial_download
        || !state.config.tracking.is_geolocation_relevant()
        || !state
            .config
            .geolite
            .strategies
            .contains(&shlink_core::config::GeolocationStrategy::GeoLite2)
    {
        return;
    }

    let downloader = match GeoLiteDownloader::new() {
        Ok(dl) => dl,
        Err(err) => {
            warn!("Failed to initialize GeoLite2 downloader: {err}");
            return;
        }
    };

    tokio::spawn(async move {
        let mut timer = tokio::time::interval(DAY);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            attempt_geolite_download(&state, &license_key, &downloader).await;
        }
    });
}

/// Evaluate `geolocation_db_updates`, optionally acquire the Redis distributed lock, download
/// `GeoLite2-City.mmdb`, record outcome, and hot-swap `state.geoip` on success.
pub async fn attempt_geolite_download(
    state: &AppState,
    license_key: &str,
    downloader: &GeoLiteDownloader,
) {
    let fs_id = state.config.geolite.db_path.clone();
    let db_path = Path::new(&fs_id);

    if !needs_refresh(db_path).await {
        return;
    }
    let fs_id_lookup = fs_id.clone();
    let recent = match run_db(state.db.clone(), move |db| async move {
        db.geolocation_updates().recent_updates(&fs_id_lookup, 15).await
    })
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            warn!("Failed querying geolocation_db_updates for automatic download: {err}");
            return;
        }
    };

    let decision =
        evaluate_geolite_update_decision(&recent, db_path.is_file(), Some(license_key), Utc::now());

    // File mtime wins over a recent DB success if an older file was restored.
    let reason = match decision {
        GeoLiteUpdateDecision::DownloadRequired { reason, .. } => reason,
        GeoLiteUpdateDecision::UpToDate => "Local database older than 30 days".into(),
        _ => {
            debug!(?decision, "GeoLite2 background download skipped");
            return;
        }
    };

    let lock_token = if let Some(redis) = state.redis.as_ref() {
        match redis.acquire_lock(GEOLITE_LOCK_KEY, GEOLITE_LOCK_TTL).await {
            Ok(Some(token)) => Some((redis.clone(), token)),
            Ok(None) => {
                debug!("Skipping GeoLite2 download because another instance holds the Redis lock");
                return;
            }
            Err(err) => {
                warn!("Failed acquiring Redis lock for GeoLite2 download: {err}");
                return;
            }
        }
    } else {
        None
    };

    let reason_clone = reason.clone();
    let fs_id_insert = fs_id.clone();
    let update = match run_db(state.db.clone(), move |db| async move {
        db.geolocation_updates().insert_started(&reason_clone, &fs_id_insert).await
    })
    .await
    {
        Ok(row) => row,
        Err(err) => {
            warn!("Failed recording GeoLite2 download start: {err}");
            if let Some((redis, token)) = lock_token {
                let _ = redis.release_lock(GEOLITE_LOCK_KEY, &token).await;
            }
            return;
        }
    };

    info!(path = %db_path.display(), "Downloading GeoLite2 database in background");
    let dl_result = downloader.download_to_path(license_key, db_path).await;

    if let Some((redis, token)) = lock_token {
        let _ = redis.release_lock(GEOLITE_LOCK_KEY, &token).await;
    }

    match dl_result {
        Ok(()) => {
            let update_id = update.id;
            if let Err(err) = run_db(state.db.clone(), move |db| async move {
                db.geolocation_updates().finish_success(update_id).await
            })
            .await
            {
                warn!("Failed marking GeoLite2 download success in database: {err}");
            }
            install_and_backfill(state, db_path).await;
        }
        Err(err) => {
            warn!("Background GeoLite2 download failed: {err}");
            let update_id = update.id;
            let err_msg = err.to_string();
            let _ = run_db(state.db.clone(), move |db| async move {
                db.geolocation_updates().finish_error(update_id, &err_msg).await
            })
            .await;
        }
    }
}

async fn install_and_backfill(state: &AppState, db_path: &Path) {
    let path = db_path.to_owned();
    match tokio::task::spawn_blocking(move || GeoIpReader::from_file(path)).await {
        Ok(Ok(reader)) => {
            *state.geoip.write().await = Some(reader.clone());
            info!(path = %db_path.display(), "GeoLite2 database hot-swapped");
            let result = run_db(state.db.clone(), move |db| async move {
                db.visits()
                    .locate_unlocated_visits(false, false, |ip| {
                        reader.resolve_ip_str(ip).ok().flatten()
                    })
                    .await
            })
            .await;
            match result {
                Ok((located, ignored)) => {
                    info!(located, ignored, "GeoLite2 backfill finished");
                }
                Err(e) => warn!("GeoLite2 backfill failed: {e}"),
            }
        }
        Ok(Err(e)) => warn!("Failed loading GeoLite2 database: {e}"),
        Err(e) => warn!("GeoLite2 reader task failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;

    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::get;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use shlink_core::AppConfig;
    use shlink_core::config::{DbConfig, DbDriver};
    use shlink_core::visit::GeolocationDbUpdateStatus;
    use shlink_db::DatabasePool;
    use tar::Builder;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    use super::*;

    fn build_sample_tar_gz(filename: &str, content: &[u8]) -> Vec<u8> {
        let mut tar_buf = Vec::new();
        {
            let mut builder = Builder::new(&mut tar_buf);
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, filename, content).unwrap();
            builder.finish().unwrap();
        }
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar_buf).unwrap();
        gz.finish().unwrap()
    }

    async fn setup_test_state(db_path: &Path, license_key: Option<&str>, skip: bool) -> AppState {
        let mut cfg = AppConfig::from_env_with(|_| None).unwrap();
        cfg.db = DbConfig {
            driver: DbDriver::Sqlite,
            host: String::new(),
            port: None,
            user: String::new(),
            password: String::new(),
            name: ":memory:".to_string(),
            unix_socket: None,
            use_encryption: false,
            tls_ca: None,
        };
        cfg.geolite.db_path = db_path.to_string_lossy().to_string();
        cfg.geolite.license_key = license_key.map(str::to_string);
        cfg.geolite.skip_initial_download = skip;

        let db = DatabasePool::connect(&cfg.db).await.unwrap();
        db.migrate(None).await.unwrap();
        AppState::new(Arc::new(cfg), db)
    }

    #[tokio::test]
    async fn stale_database_is_replaced_and_visits_backfilled() {
        use shlink_e2e::{TempDirGuard, TestGeoEntry, build_minimal_geolite_mmdb};
        let dir = TempDirGuard::new("geo-refresh");
        let path = dir.path().join("city.mmdb");
        assert!(needs_refresh(&path).await);
        let state = setup_test_state(&path, Some("key"), false).await;
        let record = shlink_db::RecordVisitInput {
            short_url_id: None,
            visit_type: shlink_core::VisitType::Regular404,
            visitor: shlink_core::Visitor::from_params(
                "test",
                "",
                Some("8.8.8.8"),
                "https://test/missing",
                None,
                None,
            ),
            date: Utc::now(),
        };
        state.db.visits().record_visit(&record).await.unwrap();
        let bytes = build_minimal_geolite_mmdb(&[TestGeoEntry {
            cidr_ip: "8.8.8.0".parse().unwrap(),
            prefix_len: 24,
            country_code: "ES",
            country_name: "Spain",
            city_name: "Madrid",
            region_name: "Madrid",
            timezone: "Europe/Madrid",
            latitude: 40.4,
            longitude: -3.7,
        }]);
        let archive = build_sample_tar_gz("GeoLite2-City/city.mmdb", &bytes);
        let app = Router::new().route("/download", get(move || async move { archive }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let dl = GeoLiteDownloader::with_url_template(format!("http://{addr}/download")).unwrap();
        std::fs::write(&path, b"old").unwrap();
        assert!(!needs_refresh(&path).await);
        attempt_geolite_download(&state, "key", &dl).await;
        assert!(state.geoip.read().await.is_none());
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - DAY * 31)
            .unwrap();
        assert!(needs_refresh(&path).await);
        attempt_geolite_download(&state, "key", &dl).await;
        assert!(!needs_refresh(&path).await);
        assert!(state.geoip.read().await.is_some());
        let (rows, _) = state
            .db
            .visits()
            .list_orphan_visits(&shlink_core::ListOrphanVisitsParams::default(), "test", None)
            .await
            .unwrap();
        assert_eq!(rows[0].visit_location.as_ref().unwrap().city_name, "Madrid");
        server.abort();
    }

    #[tokio::test]
    async fn download_records_error_when_archive_is_invalid_mmdb() {
        let temp_dir = std::env::temp_dir().join(format!("shlink_srv_geo_{}", Uuid::new_v4()));
        let mmdb_path = temp_dir.join("GeoLite2-City.mmdb");
        let state = setup_test_state(&mmdb_path, Some("test-key"), false).await;

        let archive = build_sample_tar_gz("GeoLite2-City/GeoLite2-City.mmdb", b"not-a-real-mmdb");
        let app = Router::new().route(
            "/download",
            get(move || {
                let bytes = archive.clone();
                async move { (StatusCode::OK, bytes) }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let downloader = GeoLiteDownloader::with_url_template(format!(
            "http://{addr}/download?license_key={{KEY}}"
        ))
        .unwrap();

        attempt_geolite_download(&state, "test-key", &downloader).await;

        assert!(!mmdb_path.exists());
        let updates = state
            .db
            .geolocation_updates()
            .recent_updates(&mmdb_path.to_string_lossy(), 5)
            .await
            .unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].status, GeolocationDbUpdateStatus::Error);
        assert!(state.geoip.read().await.is_none());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn download_records_error_status_on_http_failure() {
        let temp_dir = std::env::temp_dir().join(format!("shlink_srv_geo_err_{}", Uuid::new_v4()));
        let mmdb_path = temp_dir.join("GeoLite2-City.mmdb");
        let state = setup_test_state(&mmdb_path, Some("bad-key"), false).await;

        let app = Router::new().route(
            "/download",
            get(|| async { (StatusCode::UNAUTHORIZED, "invalid license key") }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let downloader = GeoLiteDownloader::with_url_template(format!(
            "http://{addr}/download?license_key={{KEY}}"
        ))
        .unwrap();

        attempt_geolite_download(&state, "bad-key", &downloader).await;

        assert!(!mmdb_path.exists());
        let updates = state
            .db
            .geolocation_updates()
            .recent_updates(&mmdb_path.to_string_lossy(), 5)
            .await
            .unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].status, GeolocationDbUpdateStatus::Error);
        assert!(updates[0].error.as_deref().unwrap_or_default().contains("401"));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn spawn_skips_when_disabled_or_missing_license() {
        let temp_dir = std::env::temp_dir().join(format!("shlink_srv_geo_skip_{}", Uuid::new_v4()));
        let mmdb_path = temp_dir.join("GeoLite2-City.mmdb");

        let state_no_key = setup_test_state(&mmdb_path, None, false).await;
        spawn_geolite_updates(state_no_key.clone());
        assert_eq!(
            state_no_key
                .db
                .geolocation_updates()
                .recent_updates(&mmdb_path.to_string_lossy(), 5)
                .await
                .unwrap(),
            Vec::new()
        );

        let state_skip = setup_test_state(&mmdb_path, Some("key"), true).await;
        spawn_geolite_updates(state_skip.clone());
        assert_eq!(
            state_skip
                .db
                .geolocation_updates()
                .recent_updates(&mmdb_path.to_string_lossy(), 5)
                .await
                .unwrap(),
            Vec::new()
        );
    }
}
