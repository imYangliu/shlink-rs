use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use uuid::Uuid;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn child_mut(&mut self) -> Option<&mut Child> {
        self.0.as_mut()
    }

    fn take(&mut self) -> Option<Child> {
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

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_shlink-rs")
}

#[test]
fn cli_help_and_invalid_args_and_config_exit_codes() {
    let help = Command::new(bin_path()).arg("--help").output().expect("run --help");
    assert!(help.status.success(), "expected --help exit 0");
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("serve"));
    assert!(stdout.contains("db:ping"));
    assert!(stdout.contains("db:migrate"));
    assert!(stdout.contains("short-url:create"));
    assert!(stdout.contains("env-var:read"));

    let bad_arg = Command::new(bin_path()).arg("--definitely-not-a-valid-flag").output().unwrap();
    assert_eq!(bad_arg.status.code(), Some(2));

    let bad_cfg = Command::new(bin_path())
        .arg("env-var:read")
        .arg("PORT")
        .env("DB_DRIVER", "oracle")
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(2));
}

#[test]
fn cli_env_var_read_and_db_lifecycle_against_sqlite() {
    let dir = TempDirGuard::new("shlink_bin_cli");
    let db_file = dir.path().join("nested").join("cli.sqlite");
    let db_str = db_file.to_string_lossy().to_string();

    let env_out = Command::new(bin_path())
        .args(["env-var:read", "PORT"])
        .env("PORT", "9191")
        .env("DB_DRIVER", "sqlite")
        .env("DB_NAME", &db_str)
        .output()
        .unwrap();
    assert!(env_out.status.success());
    assert_eq!(String::from_utf8_lossy(&env_out.stdout).trim(), "9191");

    let migrate_out = Command::new(bin_path())
        .arg("db:migrate")
        .env("DB_DRIVER", "sqlite")
        .env("DB_NAME", &db_str)
        .env("INITIAL_API_KEY", "cli-smoke-key")
        .output()
        .unwrap();
    assert!(
        migrate_out.status.success(),
        "db:migrate failed: {}",
        String::from_utf8_lossy(&migrate_out.stderr)
    );
    assert!(db_file.exists());

    let ping_out = Command::new(bin_path())
        .arg("db:ping")
        .env("DB_DRIVER", "sqlite")
        .env("DB_NAME", &db_str)
        .output()
        .unwrap();
    assert!(
        ping_out.status.success(),
        "db:ping failed: {}",
        String::from_utf8_lossy(&ping_out.stderr)
    );
    assert!(String::from_utf8_lossy(&ping_out.stdout).contains("OK: connected"));

    let missing_url = Command::new(bin_path())
        .args(["short-url:resolve", "missing-slug"])
        .env("DB_DRIVER", "sqlite")
        .env("DB_NAME", &db_str)
        .output()
        .unwrap();
    assert_eq!(missing_url.status.code(), Some(1));
}

#[tokio::test]
async fn serve_migrates_fresh_db_seeds_initial_key_and_serves_http() {
    let dir = TempDirGuard::new("shlink_bin_serve");
    let db_file = dir.path().join("serve.sqlite");
    let db_str = db_file.to_string_lossy().to_string();

    let probe = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let child = Command::new(bin_path())
        .arg("serve")
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("DB_DRIVER", "sqlite")
        .env("DB_NAME", &db_str)
        .env("INITIAL_API_KEY", "serve-smoke-key")
        .env("LOGS_FORMAT", "json")
        .env("SKIP_INITIAL_GEOLITE_DOWNLOAD", "true")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shlink-rs serve");

    let mut guard = ChildGuard::new(child);

    let client = reqwest::Client::new();
    let health_url = format!("http://127.0.0.1:{port}/rest/health");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Some(status) = guard.child_mut().and_then(|c| c.try_wait().ok().flatten()) {
            panic!("shlink-rs exited prematurely with {status}");
        }
        if let Ok(resp) = client.get(&health_url).send().await
            && resp.status() == reqwest::StatusCode::OK
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "server did not become healthy in time");

    // Verify fresh DB migration + INITIAL_API_KEY seeding worked on startup
    let short_urls_resp = client
        .get(format!("http://127.0.0.1:{port}/rest/v3/short-urls"))
        .header("X-Api-Key", "serve-smoke-key")
        .send()
        .await
        .expect("request /rest/v3/short-urls");
    assert_eq!(short_urls_resp.status(), reqwest::StatusCode::OK);

    // Verify embedded admin UI is served
    let admin_resp = client
        .get(format!("http://127.0.0.1:{port}/admin/"))
        .send()
        .await
        .expect("request /admin/");
    assert_eq!(admin_resp.status(), reqwest::StatusCode::OK);
    let admin_body = admin_resp.text().await.unwrap();
    assert!(admin_body.contains("<html"));

    // Verify graceful SIGTERM shutdown on Unix
    #[cfg(unix)]
    {
        let child = guard.take().unwrap();
        let pid = child.id().to_string();
        let kill_status = Command::new("kill").args(["-TERM", &pid]).status().unwrap();
        assert!(kill_status.success());
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "expected graceful SIGTERM exit 0, got {:?}",
            output.status
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout
                .trim()
                .lines()
                .all(|line| serde_json::from_str::<serde_json::Value>(line).is_ok()),
            "expected JSON logs when LOGS_FORMAT=json, got: {stdout}"
        );
    }
}
