#![allow(clippy::too_many_lines)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, Method, Request, StatusCode, header};
use axum::response::Html;
use axum::routing::{get, post};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shlink_core::config::{
    AppConfig, CorsAllowOrigin, ExtraPathMode, MercureConfig, MercureVersion, RedirectStatus,
    WebhookConfig, WebhookEndpoint,
};
use shlink_core::{ApiKeyMeta, DbConfig, DbDriver, NotFoundRedirects, RoleDefinition};
use shlink_db::DatabasePool;
use shlink_integrations::EventDispatcher;
use shlink_rest::{AppState, build_router};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower::ServiceExt;

fn ensure_test_web_ui_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let workspace_dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
        if workspace_dist.join("index.html").is_file() {
            return workspace_dist;
        }
        let dir = std::env::temp_dir().join(format!("shlink_rest_ui_{}", uuid::Uuid::new_v4()));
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

fn test_config() -> AppConfig {
    let mut cfg =
        AppConfig::from_env_with(|key| (key == "IS_HTTPS_ENABLED").then(|| "false".to_owned()))
            .expect("default config");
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
    cfg.url_shortener.default_domain = "localhost:8080".to_string();
    cfg.server.default_domain = "localhost:8080".to_string();
    cfg.url_shortener.auto_resolve_titles = false;
    let ui_dir = ensure_test_web_ui_dir().to_string_lossy().to_string();
    cfg.embedded_web_ui_enabled = true;
    cfg.server.embedded_web_ui_enabled = true;
    cfg.web_ui_dir = Some(ui_dir.clone());
    cfg.server.web_ui_dir = Some(ui_dir);
    cfg
}

async fn setup_db() -> DatabasePool {
    let cfg = test_config();
    let pool = DatabasePool::connect(&cfg.db).await.expect("connect sqlite");
    pool.migrate(None).await.expect("migrate");
    pool
}

async fn seed_admin_key(pool: &DatabasePool, raw_key: &str, name: &str) -> shlink_core::ApiKey {
    let meta = ApiKeyMeta::from_params(
        Some(raw_key.to_string()),
        Some(name.to_string()),
        None,
        Vec::new(),
    );
    pool.api_keys().create(&meta).await.expect("create admin key")
}

async fn body_bytes(resp: axum::response::Response) -> Vec<u8> {
    resp.into_body().collect().await.expect("collect body").to_bytes().to_vec()
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = body_bytes(resp).await;
    serde_json::from_slice(&bytes).expect("valid json response")
}

fn req_json(
    method: Method,
    uri: &str,
    api_key: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(k) = api_key {
        builder = builder.header("X-Api-Key", k);
    }
    if let Some(b) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        builder.body(Body::from(serde_json::to_vec(&b).unwrap())).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    }
}

#[tokio::test]
async fn health_and_versioning_and_not_found_problem_details() {
    let cfg = test_config();
    let db = setup_db().await;
    let admin = seed_admin_key(&db, "admin-key", "admin").await;
    let _ = admin;

    let app = build_router(AppState::new(Arc::new(cfg), db));

    for path in ["/rest/health", "/rest/v1/health", "/rest/v2/health", "/rest/v3/health"] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "path {path}");
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/health+json")
        );
        let json = body_json(resp).await;
        assert_eq!(json["status"], "pass");
        assert_eq!(json["links"]["about"], "https://shlink.io");
    }

    // Unknown REST routes return 404 application/problem+json without requiring auth
    for unknown in ["/rest/unknown", "/rest/v3/does-not-exist", "/rest/v4/short-urls"] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(unknown).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "unknown {unknown}");
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let json = body_json(resp).await;
        assert_eq!(json["type"], "https://shlink.io/api/error/not-found");
    }
}

#[tokio::test]
async fn auth_errors_malformed_json_and_validation_errors() {
    let cfg = test_config();
    let db = setup_db().await;
    seed_admin_key(&db, "valid-key", "admin").await;

    // Disabled & expired keys
    let disabled_meta = ApiKeyMeta::from_params(
        Some("disabled-key".to_string()),
        Some("disabled".to_string()),
        None,
        Vec::new(),
    );
    db.api_keys().create(&disabled_meta).await.unwrap();
    db.api_keys().disable_by_name("disabled").await.unwrap();

    let expired_meta = ApiKeyMeta::from_params(
        Some("expired-key".to_string()),
        Some("expired".to_string()),
        Some(Utc::now() - Duration::hours(1)),
        Vec::new(),
    );
    db.api_keys().create(&expired_meta).await.unwrap();

    let app = build_router(AppState::new(Arc::new(cfg), db));

    // Missing X-Api-Key
    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/short-urls", None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    let body = body_json(resp).await;
    assert_eq!(body["type"], "https://shlink.io/api/error/missing-authentication");
    assert_eq!(body["expectedHeaders"], json!(["X-Api-Key"]));

    // Missing ?apiKey on /short-urls/shorten
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v2/short-urls/shorten?longUrl=https://example.com",
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body = body_json(resp).await;
    assert_eq!(body["type"], "https://shlink.io/api/error/missing-authentication");
    assert_eq!(body["param"], "apiKey");

    // Invalid / disabled / expired keys -> 401 invalid-api-key
    for bad in ["wrong", "disabled-key", "expired-key"] {
        let resp = app
            .clone()
            .oneshot(req_json(Method::GET, "/rest/v3/short-urls", Some(bad), None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let body = body_json(resp).await;
        assert_eq!(body["type"], "https://shlink.io/api/error/invalid-api-key");
    }

    // Malformed JSON body -> 400 malformed-request-body
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/rest/v3/short-urls")
                .header("X-Api-Key", "valid-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{not valid json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = body_json(resp).await;
    assert_eq!(body["type"], "https://shlink.io/api/error/malformed-request-body");

    // Invalid data -> 400 invalid-data with invalidElements
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("valid-key"),
            Some(json!({ "longUrl": "not-a-valid-url" })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = body_json(resp).await;
    assert_eq!(body["type"], "https://shlink.io/api/error/invalid-data");
    assert_eq!(body["invalidElements"], json!(["longUrl"]));
}

#[tokio::test]
async fn short_url_crud_shorten_bracket_arrays_pagination_and_drop_default_domain() {
    let cfg = test_config();
    let db = setup_db().await;
    seed_admin_key(&db, "admin-key", "admin").await;
    let app = build_router(AppState::new(Arc::new(cfg), db));

    // Create with customSlug, tags, and default domain (should drop default domain to null)
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({
                "longUrl": "https://example.com/one",
                "customSlug": "one",
                "tags": ["Rust", "Web Dev"],
                "domain": "localhost:8080",
                "crawlable": true
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let created = body_json(resp).await;
    assert_eq!(created["shortCode"], "one");
    assert_eq!(created["shortUrl"], "http://localhost:8080/one");
    assert_eq!(created["domain"], Value::Null);
    assert_eq!(created["tags"], json!(["rust", "web-dev"]));
    assert_eq!(created["forwardQuery"], true);

    // Duplicate customSlug -> 400 non-unique-slug
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({
                "longUrl": "https://example.com/other",
                "customSlug": "one"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let err = body_json(resp).await;
    assert_eq!(err["type"], "https://shlink.io/api/error/non-unique-slug");

    // Create second URL for tag filtering
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({
                "longUrl": "https://example.com/two",
                "customSlug": "two",
                "tags": ["rust", "cli"]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // GET /short-urls default itemsPerPage = 10, bracket tags[]= and excludeTags[]=
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/short-urls?tags[]=rust&excludeTags[]=cli",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let list = body_json(resp).await;
    assert_eq!(list["shortUrls"]["pagination"]["itemsPerPage"], 10);
    assert_eq!(list["shortUrls"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(list["shortUrls"]["data"][0]["shortCode"], "one");

    // Repeated tags=rust&tags=cli with tagsMode=all
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/short-urls?tags=rust&tags=cli&tagsMode=all",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let list_all = body_json(resp).await;
    assert_eq!(list_all["shortUrls"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(list_all["shortUrls"]["data"][0]["shortCode"], "two");

    // GET /short-urls/shorten JSON & text/plain (via format=txt and Accept: text/plain)
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v1/short-urls/shorten?apiKey=admin-key&longUrl=https://example.com/short&format=txt",
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("text/plain")
    );
    let text = String::from_utf8(body_bytes(resp).await).unwrap();
    assert!(text.starts_with("http://localhost:8080/"));

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/rest/v2/short-urls/shorten?apiKey=admin-key&longUrl=https://example.com/short2")
                .header(header::ACCEPT, "text/plain")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("text/plain")
    );

    // PATCH /short-urls/one (TriState title & DropDefaultDomain)
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::PATCH,
            "/rest/v3/short-urls/one?domain=localhost:8080",
            Some("admin-key"),
            Some(json!({ "title": "Updated Title" })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["title"], "Updated Title");

    // GET /tags and GET /tags/stats default itemsPerPage = -1 (all items)
    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/tags", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let tags_res = body_json(resp).await;
    assert_eq!(tags_res["tags"]["pagination"]["pagesCount"], 1);
    assert_eq!(tags_res["tags"]["data"], json!(["cli", "rust", "web-dev"]));

    // PUT /tags rename and DELETE /tags?tags[]=...
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::PUT,
            "/rest/v3/tags",
            Some("admin-key"),
            Some(json!({ "oldName": "cli", "newName": "terminal" })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let resp = app
        .clone()
        .oneshot(req_json(
            Method::DELETE,
            "/rest/v3/tags?tags[]=terminal&tags[]=web-dev",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // DELETE /short-urls/two
    let resp = app
        .clone()
        .oneshot(req_json(Method::DELETE, "/rest/v3/short-urls/two", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn api_key_roles_enforcement() {
    let cfg = test_config();
    let db = setup_db().await;
    let admin = seed_admin_key(&db, "admin-key", "admin").await;
    let _ = admin;

    let author_meta = ApiKeyMeta::from_params(
        Some("author-key".to_string()),
        Some("author1".to_string()),
        None,
        vec![RoleDefinition::authored_short_urls()],
    );
    db.api_keys().create(&author_meta).await.unwrap();

    let dom_entity = db.domains().get_or_create("s.example.com").await.unwrap();
    let domain_meta = ApiKeyMeta::from_params(
        Some("domain-key".to_string()),
        Some("dom1".to_string()),
        None,
        vec![RoleDefinition::domain_specific(dom_entity.id, "s.example.com")],
    );
    db.api_keys().create(&domain_meta).await.unwrap();

    let no_orphan_meta = ApiKeyMeta::from_params(
        Some("no-orphan-key".to_string()),
        Some("no_orphan".to_string()),
        None,
        vec![RoleDefinition::no_orphan_visits()],
    );
    db.api_keys().create(&no_orphan_meta).await.unwrap();

    let app = build_router(AppState::new(Arc::new(cfg), db));

    // Admin creates a short URL and triggers an orphan visit
    let _ = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({ "longUrl": "https://example.com/admin", "customSlug": "adm" })),
        ))
        .await
        .unwrap();
    let _ = app
        .clone()
        .oneshot(Request::builder().uri("/missing-orphan").body(Body::empty()).unwrap())
        .await
        .unwrap();

    // Author creates their own short URL
    let _ = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("author-key"),
            Some(json!({ "longUrl": "https://example.com/auth", "customSlug": "auth1", "tags": ["own"] })),
        ))
        .await
        .unwrap();

    // Author only sees their own short URL (and non-matching apiKeyName is ignored)
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/short-urls?apiKeyName=admin",
            Some("author-key"),
            None,
        ))
        .await
        .unwrap();
    let list = body_json(resp).await;
    assert_eq!(list["shortUrls"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(list["shortUrls"]["data"][0]["shortCode"], "auth1");

    // Author cannot PUT /tags or DELETE /tags -> 403 forbidden-tag-operation
    for (m, uri, b) in [
        (Method::PUT, "/rest/v3/tags", Some(json!({"oldName": "", "newName": ""}))),
        (Method::DELETE, "/rest/v3/tags?tags[]=own", None),
    ] {
        let resp = app.clone().oneshot(req_json(m, uri, Some("author-key"), b)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let err = body_json(resp).await;
        assert_eq!(err["type"], "https://shlink.io/api/error/forbidden-tag-operation");
    }

    // DOMAIN_SPECIFIC overrides domain on POST /short-urls and GET /short-urls/shorten
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("domain-key"),
            Some(json!({
                "longUrl": "https://example.com/dom",
                "customSlug": "domslug",
                "domain": "evil.other.com"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let dom_created = body_json(resp).await;
    assert_eq!(dom_created["domain"], "s.example.com");
    assert_eq!(dom_created["shortUrl"], "http://s.example.com/domslug");

    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/short-urls/shorten?apiKey=domain-key&longUrl=https://example.com/dom2",
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["domain"], "s.example.com");

    // DOMAIN_SPECIFIC cannot PUT/DELETE tags
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::PUT,
            "/rest/v3/tags",
            Some("domain-key"),
            Some(json!({"oldName": "a", "newName": "b"})),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // NO_ORPHAN_VISITS sees 0 orphan visits
    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/visits", Some("no-orphan-key"), None))
        .await
        .unwrap();
    let stats = body_json(resp).await;
    assert_eq!(stats["visits"]["orphanVisits"]["total"], 0);

    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/visits/orphan", Some("no-orphan-key"), None))
        .await
        .unwrap();
    let orphan_list = body_json(resp).await;
    assert_eq!(orphan_list["visits"]["data"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn redirects_rules_extra_path_pixel_qr_robots_and_orphan_redirects() {
    let mut cfg = test_config();
    cfg.url_shortener.multi_segment_slugs_enabled = true;
    cfg.url_shortener.trailing_slash_enabled = true;
    cfg.url_shortener.extra_path_mode = ExtraPathMode::Append;
    cfg.redirect.status_code = RedirectStatus::Status301;
    cfg.redirect.cache_lifetime = 60;
    cfg.tracking.disable_track_param = Some("notrack".to_string());
    cfg.server.trusted_proxies = vec!["127.0.0.1".into()];
    cfg.tracking.disable_tracking_from = vec!["10.0.0.0/8".to_string()];
    cfg.not_found_redirects = shlink_core::NotFoundRedirectConfig {
        base_url_redirect: Some("https://home.example.com/{DOMAIN}".to_string()),
        regular_404_redirect: None,
        invalid_short_url_redirect: Some(
            "https://fallback.example.com/{ORIGINAL_PATH}?d={DOMAIN}".to_string(),
        ),
    };

    let db = setup_db().await;
    seed_admin_key(&db, "admin-key", "admin").await;
    let app = build_router(AppState::new(Arc::new(cfg), db));

    // Create crawlable multi-segment short URL
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({
                "longUrl": "https://example.com/default?base=1",
                "customSlug": "go/rust",
                "crawlable": true,
                "forwardQuery": true,
                "maxVisits": 15
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Set redirect rules via POST and verify GET + PATCH
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls/go/rust/redirect-rules",
            Some("admin-key"),
            Some(json!({
                "redirectRules": [
                    {
                        "longUrl": "https://android.example.com/app",
                        "conditions": [
                            { "type": "device", "matchKey": null, "matchValue": "android" },
                            { "type": "query-param", "matchKey": "promo", "matchValue": "yes" }
                        ]
                    },
                    {
                        "longUrl": "https://fr.example.com",
                        "conditions": [
                            { "type": "language", "matchKey": null, "matchValue": "fr" }
                        ]
                    }
                ]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let rules_body = body_json(resp).await;
    assert_eq!(rules_body["defaultLongUrl"], "https://example.com/default?base=1");
    assert_eq!(rules_body["redirectRules"].as_array().unwrap().len(), 2);

    // Matching Android + query param -> 301 + Cache-Control + forwarded query (excluding notrack)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/go/rust/?promo=yes&extra=42&notrack=1")
                .header(header::USER_AGENT, "Mozilla/5.0 (Linux; Android 13) Mobile")
                .header("X-Forwarded-For", "1.2.3.4")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        resp.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("private,max-age=60")
    );
    assert_eq!(
        resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("https://android.example.com/app?promo=yes&extra=42")
    );

    // Extra path append mode: /go/rust/docs/intro
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/go/rust/docs/intro?utm=1")
                .header(header::USER_AGENT, "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_5)")
                .header("X-Forwarded-For", "5.6.7.8")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("https://example.com/default/docs/intro?base=1&utm=1")
    );

    // Pixel tracking /{shortCode}/track
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/go/rust/track")
                .header(header::USER_AGENT, "Googlebot/2.1")
                .header("X-Forwarded-For", "8.8.8.8")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("image/gif")
    );
    let gif = body_bytes(resp).await;
    assert!(gif.starts_with(b"GIF89a"));

    // Request from disabled tracking CIDR (10.0.0.0/8) should NOT record a visit
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/go/rust")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:8080".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .header("X-Forwarded-For", "10.1.2.3")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::MOVED_PERMANENTLY);

    // Verify visits (2 recorded: extra-path redirect + pixel bot; first had notrack=1, last was 10.1.2.3)
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/short-urls/go/rust/visits",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let all_visits = body_json(resp).await;
    assert_eq!(all_visits["visits"]["data"].as_array().unwrap().len(), 2);

    // Tolerant ?excludeBots bare flag excludes the Googlebot pixel visit
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/short-urls/go/rust/visits?excludeBots",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    let non_bot_visits = body_json(resp).await;
    assert_eq!(non_bot_visits["visits"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(
        non_bot_visits["visits"]["data"][0]["redirectUrl"],
        "https://example.com/default/docs/intro?base=1&utm=1"
    );

    // QR Code PNG / SVG / WEBP
    for (fmt, expected_ct) in
        [("png", "image/png"), ("svg", "image/svg+xml"), ("webp", "image/webp")]
    {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/go/rust/qr-code?format={fmt}&size=180"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some(expected_ct)
        );
    }

    // QR Code missing -> 404
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/missing/qr-code").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // /robots.txt lists crawlable short code
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/robots.txt").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let robots = String::from_utf8(body_bytes(resp).await).unwrap();
    assert!(robots.contains("Allow: /go/rust"));
    assert!(robots.contains("Disallow: /"));

    // Base URL & invalid short URL orphan redirects with placeholders
    let resp = app
        .clone()
        .oneshot(
            Request::builder().uri("/").header(header::HOST, "s.test").body(Body::empty()).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("https://home.example.com/s.test")
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/unknown-slug")
                .header(header::HOST, "s.test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("https://fallback.example.com/unknown-slug?d=s.test")
    );

    // Verify orphan visits recorded and deletable
    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/visits/orphan", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(body_json(resp).await["visits"]["data"].as_array().unwrap().len(), 2);

    let resp = app
        .clone()
        .oneshot(req_json(Method::DELETE, "/rest/v3/visits/orphan", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(body_json(resp).await["deletedVisits"], 2);
}

#[tokio::test]
async fn auto_resolve_title_event_dispatcher_and_mercure() {
    let seen_hooks = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_hooks_clone = seen_hooks.clone();

    let mercure_topics = Arc::new(Mutex::new(Vec::<String>::new()));
    let mercure_topics_clone = mercure_topics.clone();

    let mock_server = Router::new()
        .route(
            "/page",
            get(|| async {
                Html("<html><head><title>Hello &amp; Welcome</title></head><body>ok</body></html>")
            }),
        )
        .route(
            "/.well-known/mercure",
            post(move |axum::Form(form): axum::Form<Vec<(String, String)>>| {
                let captured = mercure_topics_clone.clone();
                async move {
                    for (k, v) in form {
                        if k == "topic" {
                            captured.lock().await.push(v);
                        }
                    }
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/hook",
            post(move |body: axum::body::Bytes| {
                let captured = seen_hooks_clone.clone();
                async move {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    if let Some(ev) = v.get("event").and_then(Value::as_str) {
                        captured.lock().await.push(ev.to_string());
                    }
                    StatusCode::OK
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock_server).await.unwrap();
    });

    let mut cfg = test_config();
    cfg.url_shortener.auto_resolve_titles = true;
    cfg.webhooks = WebhookConfig {
        endpoints: vec![WebhookEndpoint { url: format!("http://{addr}/hook"), secret: None }],
    };
    cfg.mercure = MercureConfig {
        enabled: true,
        public_hub_url: Some("https://hub.example.com".to_string()),
        internal_hub_url: Some(format!("http://{addr}")),
        jwt_secret: Some("super-secret-signing-key-32-chars!!".to_string()),
        version: MercureVersion::Stable,
    };

    let db = setup_db().await;
    seed_admin_key(&db, "admin-key", "admin").await;

    let dispatcher = Arc::new(EventDispatcher::from_app_config(&cfg, None));
    let state = AppState::new(Arc::new(cfg), db).with_dispatcher(dispatcher);
    let app = build_router(state);

    let resp = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({
                "longUrl": format!("http://{addr}/page"),
                "customSlug": "titled"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let created = body_json(resp).await;
    assert!(created["title"].is_null(), "loopback titles are blocked");

    // Mercure info emits "token"
    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/mercure-info", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mercure = body_json(resp).await;
    assert_eq!(mercure["mercureHubUrl"], "https://hub.example.com/.well-known/mercure");
    assert!(mercure["token"].as_str().is_some_and(|t| !t.is_empty()));

    // Give background tokio::spawn webhook + mercure task a moment to complete
    for _ in 0..40 {
        if !seen_hooks.lock().await.is_empty() && !mercure_topics.lock().await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(seen_hooks.lock().await.clone(), vec!["short_url_created"]);
    assert_eq!(mercure_topics.lock().await.clone(), vec!["https://shlink.io/new-short-url"]);
}

#[tokio::test]
async fn base_path_cors_and_admin_embedded_ui() {
    let mut cfg = test_config();
    cfg.server.base_path = "/shlink".to_string();
    cfg.base_path = "/shlink".to_string();
    cfg.cors.allow_origin = CorsAllowOrigin::AuthorityWhitelist;
    cfg.cors.allow_credentials = true;
    cfg.cors.max_age = 7200;

    let db = setup_db().await;
    seed_admin_key(&db, "admin-key", "admin").await;
    db.domains().get_or_create("app.example.com").await.unwrap();

    let app = build_router(AppState::new(Arc::new(cfg), db));

    let options = app
        .clone()
        .oneshot(req_json(Method::OPTIONS, "/shlink/rest/v3/short-urls", None, None))
        .await
        .unwrap();
    assert_eq!(options.status(), StatusCode::NO_CONTENT);

    // CORS preflight on registered domain -> 204
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/shlink/rest/v3/short-urls")
                .header(header::ORIGIN, "https://app.example.com")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "X-Api-Key, Content-Type")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        resp.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).and_then(|v| v.to_str().ok()),
        Some("https://app.example.com")
    );
    assert_eq!(
        resp.headers().get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS).and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert_eq!(
        resp.headers().get(header::ACCESS_CONTROL_MAX_AGE).and_then(|v| v.to_str().ok()),
        Some("7200")
    );

    // Unregistered origin gets NO Access-Control-Allow-Origin
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/shlink/rest/health")
                .header(header::ORIGIN, "https://evil.example.org")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!resp.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));

    // /shlink/admin and /shlink/admin/short-urls serve embedded index.html with <base href="/shlink/admin/">
    for ui_path in ["/shlink/admin", "/shlink/admin/", "/shlink/admin/short-urls"] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(ui_path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "ui path {ui_path}");
        let ct =
            resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        assert!(ct.starts_with("text/html"), "ct={ct}");
        let html = String::from_utf8(body_bytes(resp).await).unwrap();
        assert!(html.contains("<base href=\"/shlink/admin/\" />"));
        assert!(html.contains("Shlink-RS Admin"));
    }

    // Also test non-base-path /admin and /domains/redirects + mercure 501
    let mut cfg_plain = test_config();
    cfg_plain.mercure.enabled = false;
    let db2 = setup_db().await;
    seed_admin_key(&db2, "admin-key", "admin").await;
    let app2 = build_router(AppState::new(Arc::new(cfg_plain), db2));

    let resp = app2
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/mercure-info", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body_json(resp).await["type"], "https://shlink.io/api/error/mercure-not-configured");

    let resp = app2
        .clone()
        .oneshot(req_json(
            Method::PATCH,
            "/rest/v3/domains/redirects",
            Some("admin-key"),
            Some(json!({
                "domain": "custom.test",
                "baseUrlRedirect": "https://custom.test/home"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let redir: NotFoundRedirects = serde_json::from_value(body_json(resp).await).unwrap();
    assert_eq!(redir.base_url_redirect.as_deref(), Some("https://custom.test/home"));

    let resp = app2
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/domains", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let domains_json = body_json(resp).await;
    let list = domains_json["domains"]["data"].as_array().unwrap();
    assert!(list.iter().any(|d| d["domain"] == "localhost:8080" && d["isDefault"] == true));
    assert!(list.iter().any(|d| d["domain"] == "custom.test" && d["isDefault"] == false));

    // Embedded static JS asset served with JavaScript MIME type
    let index_resp = app
        .clone()
        .oneshot(Request::builder().uri("/shlink/admin/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let index_html = String::from_utf8(body_bytes(index_resp).await).unwrap();
    let js_start = index_html.find("./assets/").expect("asset script tag") + 2;
    let js_end = index_html[js_start..].find('"').unwrap() + js_start;
    let asset_rel = &index_html[js_start..js_end];

    let asset_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/shlink/admin/{asset_rel}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(asset_resp.status(), StatusCode::OK);
    let asset_ct =
        asset_resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(asset_ct.contains("javascript"), "asset_ct={asset_ct}");

    let _ = (HeaderName::from_static("x-test"), HeaderValue::from_static("1"));
}

#[tokio::test]
async fn web_ui_decoupled_by_default_and_web_ui_dir_serves_safely() {
    // 1. Default config leaves Web UI disabled
    let mut default_cfg = AppConfig::from_env_with(|_| None).expect("default config");
    assert!(!default_cfg.embedded_web_ui_enabled);
    assert!(default_cfg.web_ui_dir.is_none());
    default_cfg.db = DbConfig {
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
    let db_default = DatabasePool::connect(&default_cfg.db).await.unwrap();
    db_default.migrate(None).await.unwrap();
    let app_default = build_router(AppState::new(Arc::new(default_cfg), db_default));
    for path in ["/admin", "/admin/"] {
        let resp = app_default
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "default {path} must be 404");
    }

    // 2. External WEB_UI_DIR serves assets, injects <base>, and blocks traversal / dotfiles
    let temp = std::env::temp_dir().join(format!("shlink_ui_dir_test_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(temp.join("assets")).unwrap();
    std::fs::write(
        temp.join("index.html"),
        "<!doctype html><html><head><title>Shlink-RS Admin</title></head><body><div id=\"root\"></div></body></html>",
    )
    .unwrap();
    std::fs::write(temp.join("assets/main.js"), "export const ok = true;").unwrap();
    std::fs::write(temp.join(".env"), "SECRET=1").unwrap();
    std::fs::write(temp.parent().unwrap().join("outside_secret.txt"), "nope").unwrap();

    let mut cfg = test_config();
    let dir_str = temp.to_string_lossy().to_string();
    cfg.web_ui_dir = Some(dir_str.clone());
    cfg.server.web_ui_dir = Some(dir_str);
    let db = setup_db().await;
    let app = build_router(AppState::new(Arc::new(cfg), db));

    for route in ["/admin", "/admin/", "/admin/short-urls"] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(route).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "route={route}");
        let html = String::from_utf8(body_bytes(resp).await).unwrap();
        assert!(html.contains("<base href=\"/admin/\" />"));
    }

    let js_resp = app
        .clone()
        .oneshot(Request::builder().uri("/admin/assets/main.js").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(js_resp.status(), StatusCode::OK);
    let ct = js_resp.headers().get(header::CONTENT_TYPE).unwrap().to_str().unwrap();
    assert!(ct.contains("javascript"), "ct={ct}");

    for blocked in [
        "/admin/..%2Foutside_secret.txt",
        "/admin/.env",
        "/admin/assets/missing.js",
        "/admin/missing.css",
    ] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(blocked).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "blocked={blocked}");
    }

    let _ = std::fs::remove_dir_all(&temp);
}

#[cfg(feature = "embedded-ui")]
#[tokio::test]
async fn embedded_ui_feature_serves_bundled_assets_when_enabled() {
    let mut cfg = test_config();
    cfg.web_ui_dir = None;
    cfg.server.web_ui_dir = None;
    cfg.embedded_web_ui_enabled = true;
    cfg.server.embedded_web_ui_enabled = true;
    let db = setup_db().await;
    let app = build_router(AppState::new(Arc::new(cfg), db));

    let resp =
        app.oneshot(Request::builder().uri("/admin/").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let html = String::from_utf8(body_bytes(resp).await).unwrap();
    assert!(html.contains("<base href=\"/admin/\" />"));
    assert!(html.contains("Shlink-RS Admin"));
}

#[tokio::test]
async fn not_found_html_pages_match_type_and_omit_server_fingerprint() {
    let mut cfg = test_config();
    cfg.embedded_web_ui_enabled = false;
    cfg.server.embedded_web_ui_enabled = false;
    cfg.not_found_redirects.base_url_redirect = None;
    cfg.not_found_redirects.regular_404_redirect = None;
    cfg.not_found_redirects.invalid_short_url_redirect = None;
    let db = setup_db().await;
    let app = build_router(AppState::new(Arc::new(cfg), db));

    // Single-segment missing code -> InvalidShortUrl template
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/missing-code").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let invalid_html = String::from_utf8(body_bytes(resp).await).unwrap();
    assert!(invalid_html.contains("This short link does not exist"));
    assert!(!invalid_html.to_ascii_lowercase().contains("shlink"));

    // Multi-segment missing path -> Regular404 template
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/missing/deep/path").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let regular_html = String::from_utf8(body_bytes(resp).await).unwrap();
    assert!(regular_html.contains("This page could not be found."));
    assert!(!regular_html.to_ascii_lowercase().contains("shlink"));

    // Unconfigured base URL -> Regular404 template
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let root_html = String::from_utf8(body_bytes(resp).await).unwrap();
    assert!(root_html.contains("This page could not be found."));

    // HEAD request returns empty body with text/html header
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::HEAD)
                .uri("/missing-code")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(body_bytes(resp).await, Vec::<u8>::new());
}

#[tokio::test]
async fn visits_endpoints_threshold_head_and_privacy_flags() {
    let mut cfg = test_config();
    cfg.embedded_web_ui_enabled = false;
    cfg.robots.allow_all_short_urls = true;
    cfg.delete_short_urls.visits_threshold = 2;
    cfg.delete_short_urls.check_visits_threshold = true;

    let db = setup_db().await;
    seed_admin_key(&db, "admin-key", "admin").await;
    let app = build_router(AppState::new(Arc::new(cfg), db));

    // EMBEDDED_WEB_UI_ENABLED=false -> /admin falls through to public 404
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/admin").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // ROBOTS_ALLOW_ALL_SHORT_URLS=true -> Disallow: /rest/
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/robots.txt").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let robots = String::from_utf8(body_bytes(resp).await).unwrap();
    assert!(robots.contains("Disallow: /rest/"));

    // Create short URL with tag
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({
                "longUrl": "https://example.com/target",
                "customSlug": "thresh",
                "tags": ["analytics"]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // PATCH redirect-rules also accepted; invalid condition returns 400 invalid-data
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::PATCH,
            "/rest/v3/short-urls/thresh/redirect-rules",
            Some("admin-key"),
            Some(json!({
                "redirectRules": [{
                    "longUrl": "https://example.com/bad",
                    "conditions": [{ "type": "device", "matchKey": null, "matchValue": "toaster" }]
                }]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(resp).await["type"], "https://shlink.io/api/error/invalid-data");

    let resp = app
        .clone()
        .oneshot(req_json(
            Method::PATCH,
            "/rest/v3/short-urls/thresh/redirect-rules",
            Some("admin-key"),
            Some(json!({
                "redirectRules": [{
                    "longUrl": "https://example.com/chrome",
                    "conditions": [{ "type": "browser", "matchKey": null, "matchValue": "chrome" }]
                }]
            })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // HEAD request does NOT record a visit
    let resp = app
        .clone()
        .oneshot(
            Request::builder().method(Method::HEAD).uri("/thresh").body(Body::empty()).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FOUND);

    // 2 GET requests -> reaches delete threshold (2)
    for _ in 0..2 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/thresh")
                    .header(header::USER_AGENT, "Mozilla/5.0 Chrome/146.0.0.0 Safari/537.36")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FOUND);
        assert_eq!(
            resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("https://example.com/chrome")
        );
    }

    // Tag visits, domain visits, non-orphan visits
    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/tags/analytics/visits", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["visits"]["data"].as_array().unwrap().len(), 2);

    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/tags/nope/visits", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/domains/DEFAULT/visits", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["visits"]["data"].as_array().unwrap().len(), 2);

    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/domains/nonexistent.test/visits",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/visits/non-orphan", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["visits"]["data"].as_array().unwrap().len(), 2);

    // Delete short URL blocked by threshold -> 422 invalid-short-url-deletion
    let resp = app
        .clone()
        .oneshot(req_json(Method::DELETE, "/rest/v3/short-urls/thresh", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let err = body_json(resp).await;
    assert_eq!(err["type"], "https://shlink.io/api/error/invalid-short-url-deletion");
    assert_eq!(err["threshold"], 2);

    // Delete visits then delete short URL succeeds
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::DELETE,
            "/rest/v3/short-urls/thresh/visits",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["deletedVisits"], 2);

    let resp = app
        .clone()
        .oneshot(req_json(Method::DELETE, "/rest/v3/short-urls/thresh", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn repair_iteration_1_validation_roles_trusted_proxies_and_domain_visits() {
    use axum::extract::ConnectInfo;
    use std::net::SocketAddr;

    let mut cfg = test_config();
    cfg.url_shortener.multi_segment_slugs_enabled = true;
    cfg.server.trusted_proxies = vec!["10.0.0.0/8".to_string()];

    let db = setup_db().await;
    seed_admin_key(&db, "admin-key", "admin").await;
    let no_orphan_meta = ApiKeyMeta::from_params(
        Some("no-orphan-key".to_string()),
        Some("no_orphan".to_string()),
        None,
        vec![RoleDefinition::no_orphan_visits()],
    );
    db.api_keys().create(&no_orphan_meta).await.unwrap();

    let app = build_router(AppState::new(Arc::new(cfg), db));

    // 1. Strict orderBy validation -> 400 invalid-data
    for bad_uri in [
        "/rest/v3/short-urls?orderBy=bogus-ASC",
        "/rest/v3/tags?orderBy=bogus-DESC",
        "/rest/v3/tags/stats?orderBy=visits-SIDEWAYS",
    ] {
        let resp = app
            .clone()
            .oneshot(req_json(Method::GET, bad_uri, Some("admin-key"), None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "bad_uri={bad_uri}");
        let err = body_json(resp).await;
        assert_eq!(err["type"], "https://shlink.io/api/error/invalid-data");
        assert_eq!(err["invalidElements"], json!(["orderBy"]));
    }

    // 2. Multi-segment slug ending in /short-urls/shorten requires X-Api-Key (not ?apiKey=)
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/short-urls/foo/short-urls/shorten?apiKey=admin-key",
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let auth_err = body_json(resp).await;
    assert_eq!(auth_err["expectedHeaders"], json!(["X-Api-Key"]));

    // 3. Create default-domain and custom-domain short URLs with same tag
    let _ = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({
                "longUrl": "https://default.example.com/base",
                "customSlug": "def1",
                "tags": ["shared"]
            })),
        ))
        .await
        .unwrap();
    let _ = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({
                "longUrl": "https://custom.example.com/base",
                "customSlug": "cust1",
                "domain": "custom.test",
                "tags": ["shared"]
            })),
        ))
        .await
        .unwrap();

    // Set IP rule on def1 matching 1.2.3.4 -> proxy.example.com
    let _ = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls/def1/redirect-rules",
            Some("admin-key"),
            Some(json!({
                "redirectRules": [{
                    "longUrl": "https://proxy.example.com/trusted",
                    "conditions": [{ "type": "ip-address", "matchKey": null, "matchValue": "1.2.3.4" }]
                }]
            })),
        ))
        .await
        .unwrap();

    // 4. Trusted proxies + ConnectInfo:
    // (a) No ConnectInfo (peer_addr=None) with X-Forwarded-For: 1.2.3.4 -> XFF NOT trusted
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/def1")
                .header("X-Forwarded-For", "1.2.3.4")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("https://default.example.com/base")
    );

    // (b) Untrusted peer ConnectInfo(9.9.9.9) with X-Forwarded-For: 1.2.3.4 -> XFF NOT trusted
    let mut untrusted_req = Request::builder()
        .uri("/def1")
        .header("X-Forwarded-For", "1.2.3.4")
        .body(Body::empty())
        .unwrap();
    untrusted_req
        .extensions_mut()
        .insert(ConnectInfo("9.9.9.9:5555".parse::<SocketAddr>().unwrap()));
    let resp = app.clone().oneshot(untrusted_req).await.unwrap();
    assert_eq!(
        resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("https://default.example.com/base")
    );

    // (c) Trusted peer ConnectInfo(10.1.2.3) with X-Forwarded-For: 1.2.3.4 -> XFF IS trusted
    let mut trusted_req = Request::builder()
        .uri("/def1")
        .header("X-Forwarded-For", "1.2.3.4")
        .body(Body::empty())
        .unwrap();
    trusted_req
        .extensions_mut()
        .insert(ConnectInfo("10.1.2.3:5555".parse::<SocketAddr>().unwrap()));
    let resp = app.clone().oneshot(trusted_req).await.unwrap();
    assert_eq!(
        resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("https://proxy.example.com/trusted")
    );

    // Trigger 1 visit on custom.test
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/cust1")
                .header(header::HOST, "custom.test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    // 5. Default domain visits & tag/non-orphan ?domain=localhost:8080 filtering
    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/domains/localhost:8080/visits",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["visits"]["data"].as_array().unwrap().len(), 3);

    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/tags/shared/visits?domain=localhost:8080",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["visits"]["data"].as_array().unwrap().len(), 3);

    let resp = app
        .clone()
        .oneshot(req_json(
            Method::GET,
            "/rest/v3/visits/non-orphan?domain=localhost:8080",
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["visits"]["data"].as_array().unwrap().len(), 3);

    // 6. DELETE /visits/orphan with NO_ORPHAN_VISITS returns 0 without deleting orphan visits
    let _ = app
        .clone()
        .oneshot(Request::builder().uri("/missing-one").body(Body::empty()).unwrap())
        .await
        .unwrap();

    let resp = app
        .clone()
        .oneshot(req_json(Method::DELETE, "/rest/v3/visits/orphan", Some("no-orphan-key"), None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_json(resp).await["deletedVisits"], 0);

    // Admin still sees the orphan visit
    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/visits/orphan", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(body_json(resp).await["visits"]["data"].as_array().unwrap().len(), 1);

    // 7. Atomic maxVisits enforcement under concurrent requests
    let _ = app
        .clone()
        .oneshot(req_json(
            Method::POST,
            "/rest/v3/short-urls",
            Some("admin-key"),
            Some(json!({
                "longUrl": "https://example.com/limited",
                "customSlug": "max1",
                "maxVisits": 1
            })),
        ))
        .await
        .unwrap();

    let (r1, r2) = tokio::join!(
        app.clone().oneshot(Request::builder().uri("/max1").body(Body::empty()).unwrap()),
        app.clone().oneshot(Request::builder().uri("/max1").body(Body::empty()).unwrap()),
    );
    let statuses = [r1.unwrap().status(), r2.unwrap().status()];
    assert!(statuses.contains(&StatusCode::FOUND), "statuses={statuses:?}");
    assert!(statuses.contains(&StatusCode::NOT_FOUND), "statuses={statuses:?}");

    let resp = app
        .clone()
        .oneshot(req_json(Method::GET, "/rest/v3/short-urls/max1/visits", Some("admin-key"), None))
        .await
        .unwrap();
    assert_eq!(body_json(resp).await["visits"]["data"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn restricted_keys_cannot_subscribe_or_modify_invisible_domains() {
    let mut cfg = test_config();
    cfg.mercure = MercureConfig {
        enabled: true,
        public_hub_url: Some("https://hub.example.com".into()),
        internal_hub_url: Some("http://127.0.0.1:9".into()),
        jwt_secret: Some("example-long-test-secret-for-mercure".into()),
        version: MercureVersion::Stable,
    };
    let db = setup_db().await;
    seed_admin_key(&db, "root", "admin").await;
    let domain = db.domains().get_or_create("a.example").await.unwrap();
    db.domains()
        .set_redirects(
            "b.example",
            &NotFoundRedirects::new(Some("https://old.example".into()), None, None),
            None,
        )
        .await
        .unwrap();
    let app = build_router(AppState::new(Arc::new(cfg), db.clone()));
    for (name, role) in [
        ("author", RoleDefinition::authored_short_urls()),
        ("domain", RoleDefinition::domain_specific(domain.id, "a.example")),
        ("no-orphan", RoleDefinition::no_orphan_visits()),
    ] {
        db.api_keys()
            .create(&ApiKeyMeta::from_params(Some(name.into()), None, None, vec![role]))
            .await
            .unwrap();
        for ver in ["v1", "v2", "v3"] {
            let resp = app
                .clone()
                .oneshot(req_json(
                    Method::GET,
                    &format!("/rest/{ver}/mercure-info"),
                    Some(name),
                    None,
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_IMPLEMENTED);
        }
        if name != "no-orphan" {
            let resp = app
                .clone()
                .oneshot(req_json(
                    Method::PATCH,
                    "/rest/v3/domains/redirects",
                    Some(name),
                    Some(json!({"domain":"b.example","regular404Redirect":"https://new.example"})),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        }
    }
    let d = db.domains().find_by_authority("b.example", None).await.unwrap().unwrap();
    assert_eq!(d.redirects.base_url_redirect.as_deref(), Some("https://old.example"));
    assert!(d.redirects.regular_404_redirect.is_none());
    let resp = app
        .oneshot(req_json(Method::GET, "/rest/v3/mercure-info", Some("root"), None))
        .await
        .unwrap();
    let body = body_json(resp).await;
    assert!(body["token"].is_string());
    assert_eq!(body["jwt"], body["token"]);
}

#[tokio::test]
async fn validation_cors_and_database_failure_contract() {
    let db = setup_db().await;
    seed_admin_key(&db, "root", "admin").await;
    let mut cfg = test_config();
    cfg.cors.allow_origin = CorsAllowOrigin::Reflect;
    cfg.url_shortener.multi_segment_slugs_enabled = true;
    let app = build_router(AppState::new(Arc::new(cfg), db.clone()));
    for data in [
        json!({"domain":"localhost:80000"}),
        json!({"domain":"127.0.0.1"}),
        json!({"shortCodeLength":999_999_999}),
        json!({"maxVisits":2_147_483_648_u64}),
        json!({"customSlug":"x/visits"}),
        json!({"customSlug":"x/redirect-rules"}),
        json!({"customSlug":"x/track"}),
        json!({"customSlug":"admin/abc"}),
    ] {
        let mut body = data;
        body["longUrl"] = json!("https://example.com");
        let r = app
            .clone()
            .oneshot(req_json(Method::POST, "/rest/v3/short-urls", Some("root"), Some(body)))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }
    for query in ["itemsPerPage=-2", "tagsMode=bad&orderBy=wrong", "excludeTagsMode=off"] {
        let r = app
            .clone()
            .oneshot(req_json(
                Method::GET,
                &format!("/rest/v3/short-urls?{query}"),
                Some("root"),
                None,
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let body = body_json(r).await;
        assert_eq!(body["type"], "https://shlink.io/api/error/invalid-data");
        if query.starts_with("tagsMode") {
            // PHP ListShortUrlsTest::provideInvalidFiltering
            assert_eq!(
                body,
                json!({"status":400,"title":"Invalid data","type":"https://shlink.io/api/error/invalid-data","detail":"Provided data is not valid","invalidElements":["orderBy","tagsMode"]})
            );
        }
    }
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/rest/v3/short-urls")
                .header("origin", "https://client.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.headers()["access-control-allow-origin"], "https://client.example");
    let DatabasePool::Sqlite(sqlite) = db else { unreachable!() };
    sqlite.close().await;
    let r = app.clone().oneshot(req_json(Method::GET, "/lookup", None, None)).await.unwrap();
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    let r = app
        .oneshot(req_json(Method::GET, "/rest/v3/short-urls", Some("root"), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body_json(r).await["detail"], "An internal error occurred.");
}

#[test]
fn forwarding_only_uses_trusted_tail() {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-forwarded-for", "1.1.1.1, 8.8.8.8, 10.1.1.1".parse().unwrap());
    let peer = Some("10.1.1.2".parse().unwrap());
    for (trusted, expected) in [
        (vec![], "10.1.1.2"),
        (vec!["10.0.0.0/8".into()], "8.8.8.8"),
        (vec!["2".into()], "8.8.8.8"),
    ] {
        assert_eq!(
            shlink_rest::extractors::extract_client_ip(&headers, peer, &trusted).as_deref(),
            Some(expected)
        );
    }
    assert_eq!(
        shlink_core::build_redirect_url(
            "https://example.com/?x=1",
            "x=2&flag&k=a%20b&k=c",
            true,
            None,
            None
        ),
        "https://example.com/?x=2&flag&k=a%20b&k=c"
    );
}

#[tokio::test]
async fn matomo_only_receives_normalized_addresses() {
    for disabled in [true, false] {
        let (send, mut recv) = tokio::sync::mpsc::channel(2);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let sink = Router::new().fallback(post(move |body: String| async move {
            send.send(body).await.unwrap();
            StatusCode::OK
        }));
        let server = tokio::spawn(async move { axum::serve(listener, sink).await.unwrap() });
        let db = setup_db().await;
        seed_admin_key(&db, "root", "admin").await;
        let mut cfg = test_config();
        cfg.server.trusted_proxies = vec!["127.0.0.1".into()];
        cfg.tracking.disable_ip_tracking = disabled;
        cfg.tracking.anonymize_remote_addr = true;
        cfg.matomo = shlink_core::MatomoConfig {
            enabled: true,
            base_url: Some(format!("http://{addr}")),
            site_id: Some("1".into()),
            api_token: Some("test".into()),
            ..Default::default()
        };
        let app = build_router(AppState::new(Arc::new(cfg), db));
        let r = app
            .clone()
            .oneshot(req_json(
                Method::POST,
                "/rest/v3/short-urls",
                Some("root"),
                Some(json!({"longUrl":"https://example.org","customSlug":"privacy"})),
            ))
            .await
            .unwrap();
        assert!(r.status().is_success());
        app.oneshot(
            Request::builder()
                .uri("/privacy")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:8000".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .header("X-Forwarded-For", "8.8.4.4")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        let body = tokio::time::timeout(std::time::Duration::from_secs(3), recv.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(!body.contains("8.8.4.4"));
        assert_eq!(body.contains("cip=8.8.4.0"), !disabled);
        if disabled {
            assert!(!body.contains("cip="));
        }
        server.abort();
    }
}

#[tokio::test]
async fn failing_policy_queries_and_capped_writes_do_not_redirect() {
    for statement in [
        "DROP TABLE redirect_conditions",
        "CREATE TRIGGER fail_visit BEFORE INSERT ON visits BEGIN SELECT RAISE(ABORT,'test failure'); END",
    ] {
        let db = setup_db().await;
        seed_admin_key(&db, "key", "test").await;
        let app = build_router(AppState::new(Arc::new(test_config()), db.clone()));
        let r=app.clone().oneshot(req_json(Method::POST,"/rest/v3/short-urls",Some("key"),Some(json!({"longUrl":"https://destination.example","customSlug":"limit","maxVisits":1})))).await.unwrap();
        assert!(r.status().is_success());
        let DatabasePool::Sqlite(sql) = db else { unreachable!() };
        if statement.starts_with("DROP") {
            sqlx::query("INSERT INTO short_url_redirect_rules(priority,long_url,short_url_id) SELECT 1,'https://alternate.example',id FROM short_urls").execute(&sql).await.unwrap();
        }
        sqlx::query(statement).execute(&sql).await.unwrap();
        let r = app.oneshot(req_json(Method::GET, "/limit", None, None)).await.unwrap();
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!r.headers().contains_key(header::LOCATION));
    }
}

#[tokio::test]
async fn public_methods_follow_redirect_status_and_special_routes_stay_read_only() {
    for status in [
        RedirectStatus::Status301,
        RedirectStatus::Status302,
        RedirectStatus::Status307,
        RedirectStatus::Status308,
    ] {
        let mut cfg = test_config();
        cfg.redirect.status_code = status;
        cfg.not_found_redirects.base_url_redirect = Some("https://home.test/".into());
        cfg.not_found_redirects.invalid_short_url_redirect = Some("https://missing.test/".into());
        let db = setup_db().await;
        seed_admin_key(&db, "admin-key", "admin").await;
        let app = build_router(AppState::new(Arc::new(cfg), db.clone()));
        let created = app
            .clone()
            .oneshot(req_json(
                Method::POST,
                "/rest/v3/short-urls",
                Some("admin-key"),
                Some(json!({"customSlug":"go","longUrl":"https://example.org/"})),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::OK);
        let any = status.as_u16() >= 307;
        for path in ["/", "/go", "/missing", "/robots.txt", "/go/track", "/go/qr-code"] {
            for method in
                [Method::POST, Method::PUT, Method::PATCH, Method::DELETE, Method::OPTIONS]
            {
                let resp =
                    app.clone().oneshot(req_json(method.clone(), path, None, None)).await.unwrap();
                let expected = if any && matches!(path, "/" | "/go" | "/missing") {
                    status.as_u16()
                } else {
                    405
                };
                assert_eq!(resp.status().as_u16(), expected, "{path} {method} {status:?}");
            }
        }
        let head = app.oneshot(req_json(Method::HEAD, "/go", None, None)).await.unwrap();
        assert_eq!(head.status().as_u16(), status.as_u16());
        assert_eq!(
            db.visits().get_stats(None).await.unwrap().non_orphan_visits.total,
            if any { 5 } else { 0 }
        );
    }
}

#[tokio::test]
async fn zero_limits_and_local_dates_across_api_versions() {
    let mut cfg = test_config();
    cfg.server.timezone = "Asia/Shanghai".parse().unwrap();
    let db = setup_db().await;
    seed_admin_key(&db, "admin-key", "admin").await;
    let app = build_router(AppState::new(Arc::new(cfg), db.clone()));
    for version in 1..=3 {
        let path = format!("/rest/v{version}/short-urls");
        let code = format!("paused{version}");
        let req = req_json(
            Method::POST,
            &path,
            Some("admin-key"),
            Some(
                json!({"customSlug":code,"longUrl":"https://example.com","validSince":"2020-01-01","maxVisits":0}),
            ),
        );
        let created = body_json(app.clone().oneshot(req).await.unwrap()).await;
        assert_eq!(created["meta"]["validSince"], "2019-12-31T16:00:00+00:00");
        assert_eq!(created["meta"]["maxVisits"], 0);
        for limit in [i32::MAX, 0] {
            let req = req_json(
                Method::PATCH,
                &format!("{path}/{code}"),
                Some("admin-key"),
                Some(json!({"maxVisits":limit,"validUntil":"2099-01-01 00:00:00"})),
            );
            let updated = body_json(app.clone().oneshot(req).await.unwrap()).await;
            assert_eq!(updated["meta"]["validUntil"], "2098-12-31T16:00:00+00:00");
            assert_eq!(updated["meta"]["maxVisits"], limit);
        }
        let resp = app
            .clone()
            .oneshot(req_json(Method::GET, &format!("/{code}"), None, None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(db.visits().get_stats(None).await.unwrap().non_orphan_visits.total, 0);
    let start = (Utc::now() + Duration::hours(4)).format("%Y-%m-%dT%H:%M:%S");
    let resp = app
        .oneshot(req_json(
            Method::GET,
            &format!("/rest/v3/short-urls?startDate={start}"),
            Some("admin-key"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(body_json(resp).await["shortUrls"]["data"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn cloudflare_requires_trusted_peer_and_enabled_tracking() {
    use shlink_core::config::GeolocationStrategy::{Cloudflare, GeoLite2};
    let db = setup_db().await;
    seed_admin_key(&db, "admin-key", "admin").await;
    let mut cfg = test_config();
    cfg.server.trusted_proxies = vec!["127.0.0.1".into()];
    cfg.geolite.strategies = vec![GeoLite2, Cloudflare];
    let app = build_router(AppState::new(Arc::new(cfg.clone()), db.clone()));
    for (uri, data) in [
        ("/rest/v3/short-urls", json!({"customSlug":"place","longUrl":"https://default.example/"})),
        (
            "/rest/v3/short-urls/place/redirect-rules",
            json!({"redirectRules":[{"longUrl":"https://geo.example/","conditions":[{"type":"geolocation-country-code","matchValue":"US"}]}]}),
        ),
    ] {
        let resp = app
            .clone()
            .oneshot(req_json(Method::POST, uri, Some("admin-key"), Some(data)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
    for (trusted, disabled, disable_ip) in
        [(false, false, false), (true, true, false), (true, false, true), (true, false, false)]
    {
        cfg.tracking.disable_tracking = disabled;
        cfg.tracking.disable_ip_tracking = disable_ip;
        let app = build_router(AppState::new(Arc::new(cfg.clone()), db.clone()));
        let peer = if trusted { "127.0.0.1:1234" } else { "192.0.2.10:1234" };
        let req = Request::builder()
            .uri("/place")
            .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>(peer.parse().unwrap()))
            .header("cf-ipcountry", "US")
            .header("cf-ipcity", "New%20York")
            .header("cf-region", "NY")
            .header("cf-timezone", "America/New_York")
            .header("cf-iplatitude", "40.7")
            .header("cf-iplongitude", "-74")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(
            resp.headers()[header::LOCATION],
            if trusted && !disabled && !disable_ip {
                "https://geo.example/"
            } else {
                "https://default.example/"
            }
        );
    }
    let resp = app
        .oneshot(req_json(Method::GET, "/rest/v3/short-urls/place/visits", Some("admin-key"), None))
        .await
        .unwrap();
    let body = body_json(resp).await;
    let locations = body["visits"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["visitLocation"].as_object())
        .collect::<Vec<_>>();
    assert_eq!(locations.len(), 1);
    assert_eq!(locations[0]["cityName"], "New York");
    assert_eq!(locations[0]["regionName"], "NY");
    assert_eq!(locations[0]["timezone"], "America/New_York");
    assert_eq!(locations[0]["latitude"], 40.7);
    assert_eq!(locations[0]["longitude"], -74.0);
}

#[tokio::test]
async fn webhook_summary_includes_current_visit() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let hooks = Router::new().route(
        "/hook",
        post(move |axum::Json(data): axum::Json<Value>| async move {
            if data["event"] == "visit_created" {
                tx.send(data["data"]["shortUrl"]["visitsSummary"].clone()).await.unwrap();
            }
            StatusCode::OK
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, hooks).await.unwrap();
    });
    let mut cfg = test_config();
    cfg.webhooks
        .endpoints
        .push(WebhookEndpoint { url: format!("http://{addr}/hook"), secret: None });
    let db = setup_db().await;
    seed_admin_key(&db, "admin-key", "admin").await;
    let app = build_router(AppState::new(Arc::new(cfg), db));
    let req = req_json(
        Method::POST,
        "/rest/v3/short-urls",
        Some("admin-key"),
        Some(json!({"longUrl":"https://dest.example","customSlug":"counter"})),
    );
    assert!(app.clone().oneshot(req).await.unwrap().status().is_success());
    for (ua, expected) in [
        ("Mozilla/5.0", json!({"total":1,"bots":0,"nonBots":1})),
        ("Googlebot", json!({"total":2,"bots":1,"nonBots":1})),
    ] {
        let req = Request::builder()
            .uri("/counter")
            .header("user-agent", ua)
            .body(Body::empty())
            .unwrap();
        assert!(app.clone().oneshot(req).await.unwrap().status().is_redirection());
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv()).await.unwrap(),
            Some(expected)
        );
    }
    server.abort();
}
