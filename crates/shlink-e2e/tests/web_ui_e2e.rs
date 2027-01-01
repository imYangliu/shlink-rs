#![allow(clippy::too_many_lines)]

use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::Duration;

use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use shlink_e2e::{
    ChildGuard, TempDirGuard, ensure_test_web_ui_dir, resolve_shlink_rs_binary, seed_api_key,
    setup_sqlite_pool, spawn_shlink, test_sqlite_config, wait_for_http_ok,
};

fn extract_asset_paths(html: &str, ext: &str) -> Vec<String> {
    let mut out = Vec::new();
    let needle = "./assets/";
    let mut pos = 0usize;
    while let Some(found) = html[pos..].find(needle) {
        let start = pos + found + 2; // skip "./"
        let rest = &html[start..];
        let end = rest.find(['"', '\'']).unwrap_or(rest.len());
        let candidate = &rest[..end];
        if candidate.ends_with(ext) {
            out.push(candidate.to_string());
        }
        pos = start + end;
    }
    out
}

#[tokio::test]
async fn live_shlink_rs_serves_embedded_admin_ui_and_full_admin_rest_workflow() {
    let bin = resolve_shlink_rs_binary();
    let dir = TempDirGuard::new("shlink_web_ui_e2e");
    let db_file = dir.path().join("admin_ui.sqlite");
    let db_str = db_file.to_string_lossy().to_string();

    let probe = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let child = Command::new(&bin)
        .arg("serve")
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("DEFAULT_DOMAIN", format!("127.0.0.1:{port}"))
        .env("DB_DRIVER", "sqlite")
        .env("DB_NAME", &db_str)
        .env("INITIAL_API_KEY", "ui-admin-secret")
        .env("WEB_UI_DIR", ensure_test_web_ui_dir())
        .env("SKIP_INITIAL_GEOLITE_DOWNLOAD", "true")
        .env("AUTO_RESOLVE_TITLES", "false")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn shlink-rs serve");
    let mut guard = ChildGuard::new(child);

    let base_url = format!("http://127.0.0.1:{port}");
    let client = Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    wait_for_http_ok(
        &client,
        &format!("{base_url}/rest/health"),
        &mut guard,
        Duration::from_secs(10),
    )
    .await;

    // 1. Verify /admin, /admin/, and SPA client routes all return 200 text/html with <base href="/admin/" />
    let mut index_html = String::new();
    for ui_route in ["/admin", "/admin/", "/admin/short-urls", "/admin/tags", "/admin/domains"] {
        let resp = client.get(format!("{base_url}{ui_route}")).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "route={ui_route}");
        let ct =
            resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        assert!(ct.starts_with("text/html"), "expected text/html for {ui_route}, got {ct}");
        let body = resp.text().await.unwrap();
        assert!(body.contains("<base href=\"/admin/\" />"), "missing <base> on {ui_route}");
        assert!(body.contains("<div id=\"root\""), "missing root mount on {ui_route}");
        if ui_route == "/admin/" {
            index_html = body;
        }
    }

    // 2. Verify embedded JS and CSS bundles load with 200 and accurate Content-Type
    let js_assets = extract_asset_paths(&index_html, ".js");
    let css_assets = extract_asset_paths(&index_html, ".css");
    assert!(!js_assets.is_empty(), "expected JS bundle in embedded index.html: {index_html}");
    assert!(!css_assets.is_empty(), "expected CSS bundle in embedded index.html: {index_html}");

    for js_rel in js_assets {
        let resp = client.get(format!("{base_url}/admin/{js_rel}")).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "js={js_rel}");
        let ct =
            resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        assert!(ct.contains("javascript"), "expected javascript Content-Type, got {ct}");
        assert!(!resp.bytes().await.unwrap().is_empty());
    }

    for css_rel in css_assets {
        let resp = client.get(format!("{base_url}/admin/{css_rel}")).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "css={css_rel}");
        let ct =
            resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        assert!(ct.contains("css"), "expected text/css Content-Type, got {ct}");
        assert!(!resp.bytes().await.unwrap().is_empty());
    }

    // 3. Exercise full Admin UI REST workflow against live shlink-rs server
    // Health check
    let health: Value =
        client.get(format!("{base_url}/rest/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["status"], "pass");

    // Auth validation (bad key -> 401, valid INITIAL_API_KEY -> 200)
    let bad_auth = client
        .get(format!("{base_url}/rest/v3/short-urls"))
        .header("X-Api-Key", "wrong-key")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_auth.status(), StatusCode::UNAUTHORIZED);

    let ok_auth = client
        .get(format!("{base_url}/rest/v3/short-urls?itemsPerPage=1"))
        .header("X-Api-Key", "ui-admin-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(ok_auth.status(), StatusCode::OK);

    // Short URL create -> list -> patch -> redirect rules -> visit -> tags -> domains -> visits -> delete
    let created: Value = client
        .post(format!("{base_url}/rest/v3/short-urls"))
        .header("X-Api-Key", "ui-admin-secret")
        .json(&json!({
            "longUrl": "https://shlink.io",
            "customSlug": "ui-demo",
            "tags": ["admin", "demo"],
            "title": "UI Demo"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["shortCode"], "ui-demo");

    let list: Value = client
        .get(format!("{base_url}/rest/v3/short-urls?searchTerm=UI"))
        .header("X-Api-Key", "ui-admin-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["shortUrls"]["data"].as_array().unwrap().len(), 1);

    let patched: Value = client
        .patch(format!("{base_url}/rest/v3/short-urls/ui-demo"))
        .header("X-Api-Key", "ui-admin-secret")
        .json(&json!({ "title": "UI Demo Edited" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["title"], "UI Demo Edited");

    let rules_set = client
        .post(format!("{base_url}/rest/v3/short-urls/ui-demo/redirect-rules"))
        .header("X-Api-Key", "ui-admin-secret")
        .json(&json!({
            "redirectRules": [{
                "longUrl": "https://m.shlink.io",
                "conditions": [{ "type": "device", "matchKey": null, "matchValue": "mobile" }]
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(rules_set.status(), StatusCode::OK);

    // Hit short URL and an orphan URL
    let redir = client.get(format!("{base_url}/ui-demo")).send().await.unwrap();
    assert_eq!(redir.status(), StatusCode::FOUND);
    let _ = client.get(format!("{base_url}/missing-ui-slug")).send().await.unwrap();

    // Tags stats / rename / delete
    let tag_stats: Value = client
        .get(format!("{base_url}/rest/v3/tags/stats"))
        .header("X-Api-Key", "ui-admin-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tag_stats["tags"]["data"].as_array().unwrap().len(), 2);

    let rename_tag = client
        .put(format!("{base_url}/rest/v3/tags"))
        .header("X-Api-Key", "ui-admin-secret")
        .json(&json!({ "oldName": "demo", "newName": "showcase" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rename_tag.status(), StatusCode::NO_CONTENT);

    let del_tag = client
        .delete(format!("{base_url}/rest/v3/tags?tags[]=showcase"))
        .header("X-Api-Key", "ui-admin-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(del_tag.status(), StatusCode::NO_CONTENT);

    // Domains list & redirects PATCH
    let patch_dom = client
        .patch(format!("{base_url}/rest/v3/domains/redirects"))
        .header("X-Api-Key", "ui-admin-secret")
        .json(&json!({
            "domain": "ui-custom.test",
            "regular404Redirect": "https://404.ui-custom.test"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(patch_dom.status(), StatusCode::OK);

    let domains: Value = client
        .get(format!("{base_url}/rest/v3/domains"))
        .header("X-Api-Key", "ui-admin-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        domains["domains"]["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["domain"] == "ui-custom.test")
    );

    // Visits stats / non-orphan / orphan
    let global_visits: Value = client
        .get(format!("{base_url}/rest/v3/visits"))
        .header("X-Api-Key", "ui-admin-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(global_visits["visits"]["nonOrphanVisits"]["total"], 1);
    assert_eq!(global_visits["visits"]["orphanVisits"]["total"], 1);

    let non_orphan: Value = client
        .get(format!("{base_url}/rest/v3/visits/non-orphan"))
        .header("X-Api-Key", "ui-admin-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(non_orphan["visits"]["data"].as_array().unwrap().len(), 1);

    let orphan: Value = client
        .get(format!("{base_url}/rest/v3/visits/orphan"))
        .header("X-Api-Key", "ui-admin-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(orphan["visits"]["data"].as_array().unwrap().len(), 1);

    // Delete short URL
    let del_su = client
        .delete(format!("{base_url}/rest/v3/short-urls/ui-demo"))
        .header("X-Api-Key", "ui-admin-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(del_su.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn admin_ui_respects_base_path_prefix() {
    let mut cfg = test_sqlite_config();
    cfg.server.base_path = "/my-shlink".to_string();
    cfg.base_path = "/my-shlink".to_string();

    let db = setup_sqlite_pool(None).await;
    seed_api_key(&db, "admin-key", "admin", Vec::new()).await;
    let server = spawn_shlink(cfg, db).await;
    let client = Client::new();

    for path in ["/my-shlink/admin", "/my-shlink/admin/", "/my-shlink/admin/short-urls"] {
        let resp = client.get(format!("{}{path}", server.base_url)).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "path={path}");
        let html = resp.text().await.unwrap();
        assert!(html.contains("<base href=\"/my-shlink/admin/\" />"));
    }
}

#[tokio::test]
async fn live_shlink_rs_disables_admin_ui_by_default() {
    let bin = resolve_shlink_rs_binary();
    let dir = TempDirGuard::new("shlink_web_ui_default_off");
    let db_str = dir.path().join("off.sqlite").to_string_lossy().to_string();

    let probe = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let child = Command::new(&bin)
        .arg("serve")
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("DEFAULT_DOMAIN", format!("127.0.0.1:{port}"))
        .env("DB_DRIVER", "sqlite")
        .env("DB_NAME", &db_str)
        .env("SKIP_INITIAL_GEOLITE_DOWNLOAD", "true")
        .env_remove("WEB_UI_DIR")
        .env_remove("WEB_UI_ENABLED")
        .env_remove("EMBEDDED_WEB_UI_ENABLED")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn shlink-rs serve");
    let mut guard = ChildGuard::new(child);

    let base_url = format!("http://127.0.0.1:{port}");
    let client = Client::new();
    wait_for_http_ok(
        &client,
        &format!("{base_url}/rest/health"),
        &mut guard,
        Duration::from_secs(10),
    )
    .await;

    for ui_route in ["/admin", "/admin/"] {
        let resp = client.get(format!("{base_url}{ui_route}")).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "route={ui_route}");
    }
}
