use std::io::Read;
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use flate2::read::GzDecoder;
use maxminddb::MaxMindDBError;
use reqwest::Client;
use shlink_core::visit::{GeolocationDbUpdate, GeolocationDbUpdateStatus, VisitLocationDto};
use tar::Archive;
use uuid::Uuid;

use crate::error::{IntegrationError, IntegrationResult};

pub const GEOLITE_DOWNLOAD_URL_TEMPLATE: &str = "https://download.maxmind.com/app/geoip_download?edition_id=GeoLite2-City&license_key={KEY}&suffix=tar.gz";
pub const GEOLITE_MAX_CONSECUTIVE_ERRORS: usize = 15;
pub const GEOLITE_ERROR_COOLDOWN_DAYS: i64 = 2;
pub const GEOLITE_REFRESH_DAYS: i64 = 30;

/// Thread-safe `MaxMind` `.mmdb` `GeoIP` reader.
#[derive(Debug, Clone)]
pub struct GeoIpReader {
    reader: std::sync::Arc<maxminddb::Reader<Vec<u8>>>,
}

impl GeoIpReader {
    /// Load a `MaxMind` `.mmdb` database from disk into memory.
    pub fn from_file(path: impl AsRef<Path>) -> IntegrationResult<Self> {
        let reader = maxminddb::Reader::open_readfile(path.as_ref()).map_err(|e| {
            IntegrationError::GeoIp(format!(
                "failed to open GeoIP database '{}': {e}",
                path.as_ref().display()
            ))
        })?;
        Ok(Self { reader: reader.into() })
    }

    /// Load a `MaxMind` `.mmdb` database from raw bytes.
    pub fn from_bytes(bytes: Vec<u8>) -> IntegrationResult<Self> {
        let reader = maxminddb::Reader::from_source(bytes)
            .map_err(|e| IntegrationError::GeoIp(format!("invalid GeoIP database bytes: {e}")))?;
        Ok(Self { reader: reader.into() })
    }

    /// Resolve a parsed `IpAddr` into `VisitLocationDto` (`None` if not found or empty).
    pub fn resolve_ip(&self, ip: IpAddr) -> IntegrationResult<Option<VisitLocationDto>> {
        let city: maxminddb::geoip2::City<'_> = match self.reader.lookup(ip) {
            Ok(c) => c,
            Err(MaxMindDBError::AddressNotFoundError(_)) => return Ok(None),
            Err(e) => {
                return Err(IntegrationError::GeoIp(format!("GeoIP lookup failed for {ip}: {e}")));
            }
        };

        let country_code =
            city.country.as_ref().and_then(|c| c.iso_code).unwrap_or_default().to_string();
        let country_name = city
            .country
            .as_ref()
            .and_then(|c| c.names.as_ref())
            .and_then(|n| n.get("en").copied())
            .unwrap_or_default()
            .to_string();
        let region_name = city
            .subdivisions
            .as_ref()
            .and_then(|subs| subs.first())
            .and_then(|s| s.names.as_ref())
            .and_then(|n| n.get("en").copied())
            .unwrap_or_default()
            .to_string();
        let city_name = city
            .city
            .as_ref()
            .and_then(|c| c.names.as_ref())
            .and_then(|n| n.get("en").copied())
            .unwrap_or_default()
            .to_string();
        let latitude = city.location.as_ref().and_then(|l| l.latitude).unwrap_or(0.0);
        let longitude = city.location.as_ref().and_then(|l| l.longitude).unwrap_or(0.0);
        let timezone =
            city.location.as_ref().and_then(|l| l.time_zone).unwrap_or_default().to_string();

        let dto = VisitLocationDto::new(
            city_name,
            country_code,
            country_name,
            latitude,
            longitude,
            region_name,
            timezone,
        );
        if dto.is_empty { Ok(None) } else { Ok(Some(dto)) }
    }

    /// Resolve a string IP address (`IpAddr`) into `VisitLocationDto`.
    pub fn resolve_ip_str(&self, ip: &str) -> IntegrationResult<Option<VisitLocationDto>> {
        let parsed: IpAddr = ip
            .trim()
            .parse()
            .map_err(|e| IntegrationError::InvalidInput(format!("invalid IP '{ip}': {e}")))?;
        self.resolve_ip(parsed)
    }
}

/// Decision returned by `evaluate_geolite_update_decision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeoLiteUpdateDecision {
    UpToDate,
    UpdateInProgress,
    MaxErrorsCooldown,
    LicenseMissing,
    DownloadRequired { older_db_exists: bool, reason: String },
}

/// Evaluate whether the `GeoLite2` `.mmdb` file should be downloaded/updated based on recent
/// `geolocation_db_updates` records (ordered newest first), file existence, and license key.
#[must_use]
pub fn evaluate_geolite_update_decision(
    recent_updates_desc: &[GeolocationDbUpdate],
    db_file_exists: bool,
    license_key: Option<&str>,
    now: DateTime<Utc>,
) -> GeoLiteUpdateDecision {
    let most_recent = recent_updates_desc.first();
    if let Some(latest) = most_recent
        && latest.status == GeolocationDbUpdateStatus::InProgress
        && now - latest.date_created < chrono::Duration::minutes(10)
    {
        return GeoLiteUpdateDecision::UpdateInProgress;
    }

    let mut consecutive_errors = 0usize;
    for item in recent_updates_desc.iter().take(GEOLITE_MAX_CONSECUTIVE_ERRORS) {
        if item.status == GeolocationDbUpdateStatus::Success {
            break;
        }
        if item.status == GeolocationDbUpdateStatus::Error {
            consecutive_errors += 1;
        }
    }

    let last_is_error = most_recent.is_some_and(|u| u.status == GeolocationDbUpdateStatus::Error);
    if let Some(latest) = most_recent
        && last_is_error
        && consecutive_errors >= GEOLITE_MAX_CONSECUTIVE_ERRORS
    {
        let ref_time = latest.date_updated.unwrap_or(latest.date_created);
        if now - ref_time < ChronoDuration::days(GEOLITE_ERROR_COOLDOWN_DAYS) {
            return GeoLiteUpdateDecision::MaxErrorsCooldown;
        }
    }

    let download_reason = match most_recent {
        None => Some((false, "No download attempts tracked for this instance")),
        Some(_) if !db_file_exists => Some((false, "Geolocation db file does not exist")),
        Some(latest) if latest.status == GeolocationDbUpdateStatus::InProgress => {
            Some((true, "Previous update lease expired"))
        }
        Some(_) if last_is_error => Some((true, "Max consecutive errors not reached")),
        Some(latest) => {
            let ref_time = latest.date_updated.unwrap_or(latest.date_created);
            if now - ref_time >= ChronoDuration::days(GEOLITE_REFRESH_DAYS) {
                Some((true, "Last successful attempt is old enough"))
            } else {
                None
            }
        }
    };

    let Some((older_db_exists, reason)) = download_reason else {
        return GeoLiteUpdateDecision::UpToDate;
    };

    if license_key.is_none_or(|k| k.trim().is_empty()) {
        return GeoLiteUpdateDecision::LicenseMissing;
    }

    GeoLiteUpdateDecision::DownloadRequired { older_db_exists, reason: reason.to_string() }
}

/// Async `MaxMind` GeoLite2-City `.tar.gz` downloader & atomic `.mmdb` extractor.
#[derive(Debug, Clone)]
pub struct GeoLiteDownloader {
    client: Client,
    url_template: String,
}

impl GeoLiteDownloader {
    pub fn new() -> IntegrationResult<Self> {
        Self::with_url_template(GEOLITE_DOWNLOAD_URL_TEMPLATE)
    }

    pub fn with_url_template(url_template: impl Into<String>) -> IntegrationResult<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| IntegrationError::Http(format!("failed to build HTTP client: {e}")))?;
        Ok(Self { client, url_template: url_template.into() })
    }

    /// Fetch the GeoLite2-City `.tar.gz` archive using `license_key`, extract the `.mmdb`
    /// file, and atomically write it to `dest_path`.
    pub async fn download_to_path(
        &self,
        license_key: &str,
        dest_path: &Path,
    ) -> IntegrationResult<()> {
        let trimmed_key = license_key.trim();
        if trimmed_key.is_empty() {
            return Err(IntegrationError::NotConfigured(
                "GEOLITE_LICENSE_KEY is missing".to_string(),
            ));
        }

        let url = self.url_template.replace("{KEY}", &url_encode_key(trimmed_key));
        let response = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| IntegrationError::GeoIp(format!("GeoLite2 download failed: {e}")))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(IntegrationError::GeoIp(format!(
                "GeoLite2 download returned status {status}: {body}"
            )));
        }

        let bytes = response
            .bytes()
            .await
            .map_err(|e| IntegrationError::GeoIp(format!("failed reading GeoLite2 body: {e}")))?;

        let mmdb_bytes = tokio::task::spawn_blocking(move || extract_mmdb_from_tar_gz(&bytes))
            .await
            .map_err(|e| IntegrationError::GeoIp(format!("GeoLite2 extraction panicked: {e}")))??;

        write_file_atomically(dest_path, &mmdb_bytes).await
    }
}

/// Extract the first `.mmdb` entry from a `.tar.gz` archive in memory.
pub fn extract_mmdb_from_tar_gz(tar_gz_bytes: &[u8]) -> IntegrationResult<Vec<u8>> {
    let decoder = GzDecoder::new(tar_gz_bytes);
    let mut archive = Archive::new(decoder);

    let entries = archive.entries().map_err(|e| {
        IntegrationError::GeoIp(format!("failed reading GeoLite2 tar.gz archive: {e}"))
    })?;

    for entry_res in entries {
        let mut entry = entry_res
            .map_err(|e| IntegrationError::GeoIp(format!("failed reading tar entry: {e}")))?;
        let path = entry
            .path()
            .map_err(|e| IntegrationError::GeoIp(format!("invalid tar entry path: {e}")))?;

        let is_mmdb = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mmdb"));

        if is_mmdb && entry.header().entry_type().is_file() {
            let mut out = Vec::new();
            entry.read_to_end(&mut out).map_err(|e| {
                IntegrationError::GeoIp(format!("failed extracting .mmdb entry: {e}"))
            })?;
            if out.is_empty() {
                return Err(IntegrationError::GeoIp("extracted .mmdb file is empty".to_string()));
            }
            return Ok(out);
        }
    }

    Err(IntegrationError::GeoIp("GeoLite2 archive did not contain a .mmdb file".to_string()))
}

async fn write_file_atomically(dest_path: &Path, data: &[u8]) -> IntegrationResult<()> {
    let parent =
        dest_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    tokio::fs::create_dir_all(parent).await?;

    let tmp_name = format!(
        ".{}.{}.tmp",
        dest_path.file_name().and_then(|n| n.to_str()).unwrap_or("geolite"),
        Uuid::new_v4()
    );
    let tmp_path = parent.join(tmp_name);

    tokio::fs::write(&tmp_path, data).await?;
    let check_path = tmp_path.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || GeoIpReader::from_file(check_path))
        .await
        .map_err(|e| IntegrationError::GeoIp(e.to_string()))?
    {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(err);
    }
    if let Err(e) = tokio::fs::rename(&tmp_path, dest_path).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(IntegrationError::Io(e));
    }

    Ok(())
}

fn url_encode_key(raw: &str) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    ser.append_pair("k", raw);
    let out = ser.finish();
    out.strip_prefix("k=").unwrap_or(&out).to_string()
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::get;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tar::Builder;
    use tokio::net::TcpListener;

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

    #[tokio::test]
    async fn downloader_preserves_old_file_on_invalid_mmdb() {
        let fake_mmdb = b"FAKE_MAXMIND_DB_BINARY_PAYLOAD".to_vec();
        let archive = build_sample_tar_gz("GeoLite2-City_20260101/GeoLite2-City.mmdb", &fake_mmdb);

        let app = Router::new().route(
            "/download",
            get({
                let payload = archive.clone();
                move |axum::extract::Query(q): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >| async move {
                    if q.get("license_key").map(String::as_str) == Some("valid-key") {
                        (StatusCode::OK, payload)
                    } else {
                        (StatusCode::UNAUTHORIZED, b"bad key".to_vec())
                    }
                }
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

        let temp_dir = std::env::temp_dir().join(format!("shlink_geoip_test_{}", Uuid::new_v4()));
        let dest = temp_dir.join("nested").join("GeoLite2-City.mmdb");

        tokio::fs::create_dir_all(dest.parent().unwrap()).await.unwrap();
        tokio::fs::write(&dest, b"original").await.unwrap();
        assert!(downloader.download_to_path("valid-key", &dest).await.is_err());
        let written = tokio::fs::read(&dest).await.unwrap();
        assert_eq!(written, b"original");

        let _ = tokio::fs::remove_dir_all(&temp_dir).await;
    }

    #[test]
    fn evaluates_freshness_and_15_error_cooldown_rules() {
        let now = Utc::now();

        // 1. No history -> DownloadRequired(older_db_exists = false)
        assert!(matches!(
            evaluate_geolite_update_decision(&[], false, Some("key"), now),
            GeoLiteUpdateDecision::DownloadRequired { older_db_exists: false, .. }
        ));

        // 2. Successful 5 days ago & file exists -> UpToDate
        let recent_ok = GeolocationDbUpdate {
            id: 1,
            date_created: now - ChronoDuration::days(5),
            date_updated: Some(now - ChronoDuration::days(5)),
            status: GeolocationDbUpdateStatus::Success,
            error: None,
            reason: "initial".to_string(),
            filesystem_id: "fs1".to_string(),
        };
        let stale = GeolocationDbUpdate {
            status: GeolocationDbUpdateStatus::InProgress,
            date_updated: None,
            ..recent_ok.clone()
        };
        assert!(matches!(
            evaluate_geolite_update_decision(&[stale], false, Some("license"), now),
            GeoLiteUpdateDecision::DownloadRequired { .. }
        ));
        assert_eq!(
            evaluate_geolite_update_decision(
                std::slice::from_ref(&recent_ok),
                true,
                Some("key"),
                now
            ),
            GeoLiteUpdateDecision::UpToDate
        );

        // 3. Successful 31 days ago -> DownloadRequired(older_db_exists = true)
        let stale_ok = GeolocationDbUpdate {
            date_updated: Some(now - ChronoDuration::days(31)),
            ..recent_ok.clone()
        };
        assert!(matches!(
            evaluate_geolite_update_decision(&[stale_ok], true, Some("key"), now),
            GeoLiteUpdateDecision::DownloadRequired { older_db_exists: true, .. }
        ));

        // 4. 15 consecutive errors within 2 days -> MaxErrorsCooldown
        let errors_15: Vec<GeolocationDbUpdate> = (0..15)
            .map(|i| GeolocationDbUpdate {
                id: i,
                date_created: now - ChronoDuration::hours(i + 1),
                date_updated: Some(now - ChronoDuration::hours(i + 1)),
                status: GeolocationDbUpdateStatus::Error,
                error: Some("500".to_string()),
                reason: "retry".to_string(),
                filesystem_id: "fs1".to_string(),
            })
            .collect();
        assert_eq!(
            evaluate_geolite_update_decision(&errors_15, true, Some("key"), now),
            GeoLiteUpdateDecision::MaxErrorsCooldown
        );

        // 5. Missing license key when download is needed -> LicenseMissing
        assert_eq!(
            evaluate_geolite_update_decision(&[], false, None, now),
            GeoLiteUpdateDecision::LicenseMissing
        );
    }

    #[test]
    fn extract_mmdb_errors_when_missing_and_reader_rejects_invalid_bytes() {
        let archive_without_mmdb = build_sample_tar_gz("README.txt", b"hello");
        assert!(matches!(
            extract_mmdb_from_tar_gz(&archive_without_mmdb),
            Err(IntegrationError::GeoIp(_))
        ));
        assert!(matches!(
            GeoIpReader::from_bytes(b"not-a-valid-mmdb".to_vec()),
            Err(IntegrationError::GeoIp(_))
        ));
    }
}
