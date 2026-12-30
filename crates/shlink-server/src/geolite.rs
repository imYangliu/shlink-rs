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

/// Spawn a non-blocking background task to download the initial `GeoLite2-City.mmdb` file
/// if a license key is configured, initial download is not skipped, and the file does not yet exist.
pub fn spawn_initial_geolite_download(state: AppState) {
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

    if state.config.geolite.skip_initial_download {
        debug!("Skipping initial GeoLite2 download because SKIP_INITIAL_GEOLITE_DOWNLOAD=true");
        return;
    }

    if Path::new(&state.config.geolite.db_path).exists() {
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
        attempt_geolite_download(&state, &license_key, &downloader).await;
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

    let fs_id_lookup = fs_id.clone();
    let recent = match run_db(state.db.clone(), move |db| async move {
        db.geolocation_updates().recent_updates(&fs_id_lookup, 15).await
    })
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            warn!("Failed querying geolocation_db_updates for initial download: {err}");
            return;
        }
    };

    let decision =
        evaluate_geolite_update_decision(&recent, db_path.is_file(), Some(license_key), Utc::now());

    let GeoLiteUpdateDecision::DownloadRequired { reason, .. } = decision else {
        debug!(?decision, "Initial GeoLite2 background download skipped");
        return;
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

    info!(path = %db_path.display(), "Downloading initial GeoLite2 database in background");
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
            match GeoIpReader::from_file(db_path) {
                Ok(reader) => {
                    *state.geoip.write().await = Some(reader);
                    info!(
                        path = %db_path.display(),
                        "GeoLite2 database downloaded and hot-swapped into AppState"
                    );
                }
                Err(err) => {
                    warn!(
                        path = %db_path.display(),
                        "GeoLite2 database downloaded but failed to load into GeoIpReader: {err}"
                    );
                }
            }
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
        spawn_initial_geolite_download(state_no_key.clone());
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
        spawn_initial_geolite_download(state_skip.clone());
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
