//! Shared black-box acceptance and integration test helpers for Shlink-RS.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use shlink_core::config::{AppConfig, DbConfig, DbDriver};
use shlink_core::{ApiKey, ApiKeyMeta, RoleDefinition};
use shlink_db::DatabasePool;
use shlink_rest::{AppState, build_router};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// RAII temporary directory guard removed on drop.
pub struct TempDirGuard(PathBuf);

impl TempDirGuard {
    #[must_use]
    pub fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    #[must_use]
    pub fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// RAII child process guard that kills and reaps the spawned process on drop.
pub struct ChildGuard(Option<Child>);

impl ChildGuard {
    #[must_use]
    pub fn new(child: Child) -> Self {
        Self(Some(child))
    }

    pub fn child_mut(&mut self) -> Option<&mut Child> {
        self.0.as_mut()
    }

    pub fn take(&mut self) -> Option<Child> {
        self.0.take()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Live spawned Axum server listening on an ephemeral localhost port.
pub struct LiveServer {
    pub base_url: String,
    pub authority: String,
    handle: JoinHandle<()>,
}

impl Drop for LiveServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// Return the built `web/dist` directory if present, or a deterministic temp fixture directory.
#[must_use]
pub fn ensure_test_web_ui_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let workspace_dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
        if workspace_dist.join("index.html").is_file() {
            return workspace_dist;
        }
        let dir = std::env::temp_dir().join(format!("shlink_e2e_ui_{}", Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("assets")).expect("create fixture web ui dir");
        std::fs::write(
            dir.join("index.html"),
            r#"<!doctype html><html><head><title>Shlink-RS Admin</title><script type="module" src="./assets/app.js"></script><link rel="stylesheet" href="./assets/app.css"></head><body><div id="root"></div></body></html>"#,
        )
        .expect("write fixture index.html");
        std::fs::write(dir.join("assets/app.js"), "console.log('shlink-rs');").expect("write js");
        std::fs::write(dir.join("assets/app.css"), "body{}").expect("write css");
        dir
    })
    .clone()
}

/// Build an isolated `AppConfig` backed by SQLite `:memory:` with title auto-resolution disabled
/// and Web UI enabled using `ensure_test_web_ui_dir()`.
#[must_use]
pub fn test_sqlite_config() -> AppConfig {
    let mut cfg =
        AppConfig::from_env_with(|key| (key == "IS_HTTPS_ENABLED").then(|| "false".to_owned()))
            .expect("default AppConfig");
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
    cfg.default_domain = "localhost:8080".to_string();
    cfg.server.default_domain = "localhost:8080".to_string();
    cfg.url_shortener.default_domain = "localhost:8080".to_string();
    cfg.url_shortener.auto_resolve_titles = false;
    let ui_dir = ensure_test_web_ui_dir().to_string_lossy().to_string();
    cfg.embedded_web_ui_enabled = true;
    cfg.server.embedded_web_ui_enabled = true;
    cfg.web_ui_dir = Some(ui_dir.clone());
    cfg.server.web_ui_dir = Some(ui_dir);
    cfg.geolite.skip_initial_download = true;
    cfg
}

/// Connect and migrate a fresh SQLite `:memory:` pool.
pub async fn setup_sqlite_pool(initial_api_key: Option<&str>) -> DatabasePool {
    let cfg = test_sqlite_config();
    let pool = DatabasePool::connect(&cfg.db).await.expect("connect sqlite");
    pool.migrate(initial_api_key).await.expect("migrate sqlite");
    pool
}

/// Seed an API key with optional roles into `pool`.
pub async fn seed_api_key(
    pool: &DatabasePool,
    raw_key: &str,
    name: &str,
    roles: Vec<RoleDefinition>,
) -> ApiKey {
    let meta =
        ApiKeyMeta::from_params(Some(raw_key.to_string()), Some(name.to_string()), None, roles);
    pool.api_keys().create(&meta).await.expect("create api key")
}

/// Spawn an Axum `Router` onto an ephemeral `127.0.0.1:0` `TcpListener` with `ConnectInfo<SocketAddr>`.
pub async fn spawn_router(router: Router) -> LiveServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ephemeral listener");
    let addr = listener.local_addr().expect("listener local_addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    LiveServer { base_url: format!("http://{addr}"), authority: addr.to_string(), handle }
}

/// Spawn a live Shlink router from `(AppConfig, DatabasePool)`.
pub async fn spawn_shlink(cfg: AppConfig, db: DatabasePool) -> LiveServer {
    let state = AppState::new(Arc::new(cfg), db);
    spawn_router(build_router(state)).await
}

/// Ask Cargo for an up-to-date binary, including the current embedded assets.
#[must_use]
pub fn resolve_shlink_rs_binary() -> PathBuf {
    let output = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "build",
            "--locked",
            "-p",
            "shlink-server",
            "--bin",
            "shlink-rs",
            "--message-format=json-render-diagnostics",
        ])
        .output()
        .expect("cargo build");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|msg| {
            msg["executable"]
                .as_str()
                .map(PathBuf::from)
                .filter(|_| msg["target"]["name"] == "shlink-rs")
        })
        .expect("cargo executable artifact")
}

/// Wait for an HTTP endpoint to return `200 OK` before timing out.
pub async fn wait_for_http_ok(
    client: &reqwest::Client,
    url: &str,
    child: &mut ChildGuard,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(status) = child.child_mut().and_then(|c| c.try_wait().ok().flatten()) {
            panic!("shlink-rs child exited prematurely with status {status}");
        }
        if let Ok(resp) = client.get(url).send().await
            && resp.status() == reqwest::StatusCode::OK
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for HTTP 200 at {url}");
}

/// `GeoIP` record specification for [`build_minimal_geolite_mmdb`].
#[derive(Debug, Clone)]
pub struct TestGeoEntry {
    pub cidr_ip: Ipv4Addr,
    pub prefix_len: u8,
    pub country_code: &'static str,
    pub country_name: &'static str,
    pub region_name: &'static str,
    pub city_name: &'static str,
    pub timezone: &'static str,
    pub latitude: f64,
    pub longitude: f64,
}

/// Build a valid `MaxMindDB` v2.0 `GeoLite2-City` binary containing the given IPv4 CIDR entries.
/// Used for deterministic offline `GeoIP` redirect & visit geolocation E2E tests.
#[must_use]
pub fn build_minimal_geolite_mmdb(entries: &[TestGeoEntry]) -> Vec<u8> {
    #[derive(Clone, Copy)]
    enum Edge {
        Node(usize),
        Data(usize),
        Empty,
    }

    // 1. Encode each entry's GeoIP2 City record into the data section
    let mut data_section = Vec::new();
    let mut data_offsets = Vec::with_capacity(entries.len());
    for entry in entries {
        data_offsets.push(data_section.len());
        encode_geoip2_city_record(&mut data_section, entry);
    }

    // 2. Build an IPv4 binary search tree with 24-bit records
    let mut nodes: Vec<[Edge; 2]> = vec![[Edge::Empty, Edge::Empty]];
    for (idx, entry) in entries.iter().enumerate() {
        let ip_bits = u32::from(entry.cidr_ip);
        let mut cur = 0usize;
        for depth in 0..entry.prefix_len {
            let bit = ((ip_bits >> (31 - depth)) & 1) as usize;
            if depth + 1 == entry.prefix_len {
                nodes[cur][bit] = Edge::Data(data_offsets[idx]);
            } else {
                match nodes[cur][bit] {
                    Edge::Node(next) => cur = next,
                    Edge::Empty | Edge::Data(_) => {
                        let next = nodes.len();
                        nodes.push([Edge::Empty, Edge::Empty]);
                        nodes[cur][bit] = Edge::Node(next);
                        cur = next;
                    }
                }
            }
        }
    }

    let node_count = nodes.len();
    let mut out = Vec::with_capacity(node_count * 6 + 16 + data_section.len() + 128);

    for [left, right] in nodes {
        for edge in [left, right] {
            let val = match edge {
                Edge::Node(n) => n,
                Edge::Empty => node_count,
                Edge::Data(offset) => node_count + 16 + offset,
            };
            let bytes = u32::try_from(val).expect("24-bit record fits u32").to_be_bytes();
            out.extend_from_slice(&bytes[1..4]);
        }
    }

    // 16-byte zero separator between search tree and data section
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&data_section);

    // Metadata marker + encoded metadata map
    out.extend_from_slice(b"\xab\xcd\xefMaxMind.com");
    encode_mmdb_metadata(&mut out, u32::try_from(node_count).expect("node_count fits u32"));
    out
}

fn encode_geoip2_city_record(buf: &mut Vec<u8>, entry: &TestGeoEntry) {
    // Top-level map: { city, country, location, subdivisions } -> 4 pairs
    mmdb_map_header(buf, 4);

    // city: { names: { en: city_name } }
    mmdb_str(buf, "city");
    mmdb_map_header(buf, 1);
    mmdb_str(buf, "names");
    mmdb_map_header(buf, 1);
    mmdb_str(buf, "en");
    mmdb_str(buf, entry.city_name);

    // country: { iso_code, names: { en: country_name } }
    mmdb_str(buf, "country");
    mmdb_map_header(buf, 2);
    mmdb_str(buf, "iso_code");
    mmdb_str(buf, entry.country_code);
    mmdb_str(buf, "names");
    mmdb_map_header(buf, 1);
    mmdb_str(buf, "en");
    mmdb_str(buf, entry.country_name);

    // location: { latitude, longitude, time_zone }
    mmdb_str(buf, "location");
    mmdb_map_header(buf, 3);
    mmdb_str(buf, "latitude");
    mmdb_f64(buf, entry.latitude);
    mmdb_str(buf, "longitude");
    mmdb_f64(buf, entry.longitude);
    mmdb_str(buf, "time_zone");
    mmdb_str(buf, entry.timezone);

    // subdivisions: [ { names: { en: region_name } } ]
    mmdb_str(buf, "subdivisions");
    mmdb_array_header(buf, 1);
    mmdb_map_header(buf, 1);
    mmdb_str(buf, "names");
    mmdb_map_header(buf, 1);
    mmdb_str(buf, "en");
    mmdb_str(buf, entry.region_name);
}

fn encode_mmdb_metadata(buf: &mut Vec<u8>, node_count: u32) {
    mmdb_map_header(buf, 9);

    mmdb_str(buf, "binary_format_major_version");
    mmdb_u16(buf, 2);

    mmdb_str(buf, "binary_format_minor_version");
    mmdb_u16(buf, 0);

    mmdb_str(buf, "build_epoch");
    mmdb_u64(buf, 1_700_000_000);

    mmdb_str(buf, "database_type");
    mmdb_str(buf, "GeoLite2-City");

    mmdb_str(buf, "description");
    mmdb_map_header(buf, 1);
    mmdb_str(buf, "en");
    mmdb_str(buf, "Shlink-RS E2E Test GeoLite2 DB");

    mmdb_str(buf, "ip_version");
    mmdb_u16(buf, 4);

    mmdb_str(buf, "languages");
    mmdb_array_header(buf, 1);
    mmdb_str(buf, "en");

    mmdb_str(buf, "node_count");
    mmdb_u32(buf, node_count);

    mmdb_str(buf, "record_size");
    mmdb_u16(buf, 24);
}

fn mmdb_type_size(buf: &mut Vec<u8>, type_num: u8, len: usize) {
    if type_num <= 7 {
        if len < 29 {
            let len_u8 = u8::try_from(len).expect("len < 29");
            buf.push((type_num << 5) | len_u8);
        } else {
            assert!(len < 285, "test mmdb encoder supports lengths < 285 (got {len})");
            buf.push((type_num << 5) | 0x1d);
            buf.push(u8::try_from(len - 29).expect("len - 29 < 256"));
        }
    } else {
        assert!(len < 29, "extended mmdb type supports lengths < 29 (got {len})");
        let len_u8 = u8::try_from(len).expect("len < 29");
        buf.push(len_u8);
        buf.push(type_num - 7);
    }
}

fn mmdb_str(buf: &mut Vec<u8>, s: &str) {
    mmdb_type_size(buf, 2, s.len());
    buf.extend_from_slice(s.as_bytes());
}

fn mmdb_f64(buf: &mut Vec<u8>, v: f64) {
    mmdb_type_size(buf, 3, 8);
    buf.extend_from_slice(&v.to_be_bytes());
}

fn mmdb_u16(buf: &mut Vec<u8>, v: u16) {
    let bytes = v.to_be_bytes();
    let trimmed = trim_leading_zeros(&bytes);
    mmdb_type_size(buf, 5, trimmed.len());
    buf.extend_from_slice(trimmed);
}

fn mmdb_u32(buf: &mut Vec<u8>, v: u32) {
    let bytes = v.to_be_bytes();
    let trimmed = trim_leading_zeros(&bytes);
    mmdb_type_size(buf, 6, trimmed.len());
    buf.extend_from_slice(trimmed);
}

fn mmdb_u64(buf: &mut Vec<u8>, v: u64) {
    let bytes = v.to_be_bytes();
    let trimmed = trim_leading_zeros(&bytes);
    mmdb_type_size(buf, 9, trimmed.len());
    buf.extend_from_slice(trimmed);
}

fn mmdb_map_header(buf: &mut Vec<u8>, len: usize) {
    mmdb_type_size(buf, 7, len);
}

fn mmdb_array_header(buf: &mut Vec<u8>, len: usize) {
    mmdb_type_size(buf, 11, len);
}

fn trim_leading_zeros(bytes: &[u8]) -> &[u8] {
    let first_nonzero = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    &bytes[first_nonzero..]
}

#[cfg(test)]
mod tests {
    use shlink_integrations::GeoIpReader;

    use super::*;

    #[test]
    fn minimal_geolite_mmdb_resolves_ip_entries() {
        let bytes = build_minimal_geolite_mmdb(&[
            TestGeoEntry {
                cidr_ip: Ipv4Addr::new(198, 51, 100, 0),
                prefix_len: 24,
                country_code: "ES",
                country_name: "Spain",
                region_name: "Madrid",
                city_name: "Madrid",
                timezone: "Europe/Madrid",
                latitude: 40.4165,
                longitude: -3.7026,
            },
            TestGeoEntry {
                cidr_ip: Ipv4Addr::new(203, 0, 113, 0),
                prefix_len: 24,
                country_code: "JP",
                country_name: "Japan",
                region_name: "Tokyo",
                city_name: "Tokyo",
                timezone: "Asia/Tokyo",
                latitude: 35.6762,
                longitude: 139.6503,
            },
        ]);

        let reader = GeoIpReader::from_bytes(bytes).expect("parse minimal mmdb");
        let es = reader.resolve_ip_str("198.51.100.42").unwrap().expect("ES match");
        assert_eq!(es.country_code, "ES");
        assert_eq!(es.city_name, "Madrid");

        let jp = reader.resolve_ip_str("203.0.113.7").unwrap().expect("JP match");
        assert_eq!(jp.country_code, "JP");
        assert_eq!(jp.city_name, "Tokyo");

        assert!(reader.resolve_ip_str("192.0.2.1").unwrap().is_none());
    }
}
