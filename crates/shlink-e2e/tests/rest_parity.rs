#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use chrono::{Duration, Utc};
use reqwest::{Client, Method, StatusCode, header};
use serde_json::{Value, json};
use shlink_core::config::{CorsAllowOrigin, DbConfig, DbDriver, MercureConfig, MercureVersion};
use shlink_core::{ApiKeyMeta, RoleDefinition};
use shlink_db::DatabasePool;
use shlink_e2e::{TempDirGuard, seed_api_key, setup_sqlite_pool, spawn_shlink, test_sqlite_config};

async fn send_json(
    client: &Client,
    method: Method,
    url: &str,
    api_key: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, reqwest::header::HeaderMap, Value) {
    let mut req = client.request(method, url);
    if let Some(k) = api_key {
        req = req.header("X-Api-Key", k);
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req.send().await.expect("send http request");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.bytes().await.expect("read body");
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, headers, parsed)
}

fn assert_problem_json(
    status: StatusCode,
    headers: &reqwest::header::HeaderMap,
    body: &Value,
    expected_status: StatusCode,
    expected_code: &str,
) {
    assert_eq!(status, expected_status, "body={body}");
    assert_eq!(
        headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/problem+json"),
        "expected problem+json header for {expected_code}"
    );
    assert_eq!(body["type"], format!("https://shlink.io/api/error/{expected_code}"));
    assert_eq!(body["status"], expected_status.as_u16());
    assert!(body["title"].as_str().is_some_and(|s| !s.is_empty()));
}

#[tokio::test]
async fn all_18_openapi_groups_across_v1_v2_v3_and_error_shapes() {
    let mut cfg = test_sqlite_config();
    cfg.url_shortener.multi_segment_slugs_enabled = true;
    cfg.delete_short_urls.visits_threshold = 2;
    cfg.delete_short_urls.check_visits_threshold = true;
    cfg.mercure = MercureConfig {
        enabled: true,
        public_hub_url: Some("https://hub.example.com".to_string()),
        internal_hub_url: Some("http://127.0.0.1:9".to_string()),
        jwt_secret: Some("mercure-secret-key-at-least-32-chars!!".to_string()),
        version: MercureVersion::Stable,
    };

    let db = setup_sqlite_pool(None).await;
    seed_api_key(&db, "admin-key", "admin", Vec::new()).await;

    let server = spawn_shlink(cfg, db).await;
    let client = Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();

    // 1. Health endpoints: /rest/health and /rest/v{1,2,3}/health (no auth required)
    for path in ["/rest/health", "/rest/v1/health", "/rest/v2/health", "/rest/v3/health"] {
        let resp = client.get(format!("{}{path}", server.base_url)).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "path={path}");
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/health+json")
        );
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["status"], "pass");
        assert!(body["version"].as_str().is_some());
        assert_eq!(body["links"]["about"], "https://shlink.io");
    }

    // Exercise every REST endpoint group across v1, v2, and v3
    for ver in ["v1", "v2", "v3"] {
        let api_base = format!("{}/rest/{ver}", server.base_url);
        let slug = format!("team/{ver}-item");

        // 2. POST /short-urls
        let (st, _, created) = send_json(
            &client,
            Method::POST,
            &format!("{api_base}/short-urls"),
            Some("admin-key"),
            Some(json!({
                "longUrl": format!("https://example.com/{ver}"),
                "customSlug": slug,
                "tags": ["Rust Lang", ver],
                "title": format!("Title {ver}"),
                "crawlable": true,
                "forwardQuery": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "POST /short-urls {ver}: {created}");
        assert_eq!(created["shortCode"], slug);
        assert_eq!(created["tags"], json!(["rust-lang", ver]));
        assert_eq!(created["visitsSummary"], json!({"total": 0, "nonBots": 0, "bots": 0}));
        assert_eq!(created["hasRedirectRules"], false);

        // 3. GET /short-urls (pagination default = 10, searchTerm, bracket tags[])
        let (st, _, listed) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/short-urls?tags[]=rust-lang&tags[]={ver}&tagsMode=all"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(listed["shortUrls"]["pagination"]["itemsPerPage"], 10);
        assert_eq!(listed["shortUrls"]["data"].as_array().unwrap().len(), 1);

        // 4. GET /short-urls/shorten (query ?apiKey= auth, JSON + text/plain)
        let (st, _, shorten_json) = send_json(
            &client,
            Method::GET,
            &format!(
                "{api_base}/short-urls/shorten?apiKey=admin-key&longUrl=https://shorten.example/{ver}"
            ),
            None,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(shorten_json["longUrl"], format!("https://shorten.example/{ver}"));

        let txt_resp = client
            .get(format!(
                "{api_base}/short-urls/shorten?apiKey=admin-key&longUrl=https://shorten.example/{ver}-txt&format=txt"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(txt_resp.status(), StatusCode::OK);
        assert_eq!(
            txt_resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("text/plain")
        );
        let txt_url = txt_resp.text().await.unwrap();
        assert!(txt_url.starts_with("http://localhost:8080/"));

        // 5. GET + PATCH /short-urls/{shortCode} (multi-segment)
        let (st, _, fetched) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/short-urls/{slug}"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(fetched["shortCode"], slug);

        let (st, _, patched) = send_json(
            &client,
            Method::PATCH,
            &format!("{api_base}/short-urls/{slug}"),
            Some("admin-key"),
            Some(json!({ "title": Value::Null, "maxVisits": 50 })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(patched["title"], Value::Null);
        assert_eq!(patched["meta"]["maxVisits"], 50);

        // 6. POST + PATCH + GET /short-urls/{shortCode}/redirect-rules
        let (st, _, rules_res) = send_json(
            &client,
            Method::POST,
            &format!("{api_base}/short-urls/{slug}/redirect-rules"),
            Some("admin-key"),
            Some(json!({
                "redirectRules": [
                    {
                        "longUrl": format!("https://mobile.example.com/{ver}"),
                        "conditions": [
                            { "type": "device", "matchKey": null, "matchValue": "mobile" }
                        ]
                    }
                ]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(rules_res["defaultLongUrl"], format!("https://example.com/{ver}"));
        assert_eq!(rules_res["redirectRules"].as_array().unwrap().len(), 1);

        let (st, _, rules_get) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/short-urls/{slug}/redirect-rules"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(rules_get["redirectRules"][0]["priority"], 1);

        // Trigger 1 non-bot redirect visit + 1 pixel bot visit + 1 orphan visit
        let redir_resp = client
            .get(format!("{}/{slug}", server.base_url))
            .header(header::USER_AGENT, "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)")
            .send()
            .await
            .unwrap();
        assert_eq!(redir_resp.status(), StatusCode::FOUND);
        assert_eq!(
            redir_resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some(format!("https://mobile.example.com/{ver}").as_str())
        );

        let pixel_resp = client
            .get(format!("{}/{slug}/track", server.base_url))
            .header(header::USER_AGENT, "Googlebot/2.1")
            .send()
            .await
            .unwrap();
        assert_eq!(pixel_resp.status(), StatusCode::OK);
        assert_eq!(
            pixel_resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("image/gif")
        );

        let orphan_resp =
            client.get(format!("{}/no-such-{ver}", server.base_url)).send().await.unwrap();
        assert_eq!(orphan_resp.status(), StatusCode::NOT_FOUND);

        // 7. GET /short-urls/{shortCode}/visits (default itemsPerPage = -1 -> pagesCount 1)
        let (st, _, su_visits) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/short-urls/{slug}/visits"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(su_visits["visits"]["pagination"]["pagesCount"], 1);
        assert_eq!(su_visits["visits"]["data"].as_array().unwrap().len(), 2);

        // 8. Tags endpoints: GET /tags, GET /tags/stats, GET /tags/{tag}/visits, PUT /tags, DELETE /tags
        let (st, _, tags_list) =
            send_json(&client, Method::GET, &format!("{api_base}/tags"), Some("admin-key"), None)
                .await;
        assert_eq!(st, StatusCode::OK);
        assert!(tags_list["tags"]["data"].as_array().unwrap().contains(&json!(ver)));

        let (st, _, tags_stats) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/tags/stats?orderBy=visits-DESC"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(tags_stats["tags"]["data"].as_array().unwrap().iter().any(|t| t["tag"] == ver));

        let (st, _, tag_visits) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/tags/{ver}/visits?excludeBots=true"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(tag_visits["visits"]["data"].as_array().unwrap().len(), 1);

        let renamed_tag = format!("{ver}-renamed");
        let (st, _, _) = send_json(
            &client,
            Method::PUT,
            &format!("{api_base}/tags"),
            Some("admin-key"),
            Some(json!({ "oldName": ver, "newName": renamed_tag })),
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // 9. Domains endpoints: PATCH /domains/redirects, GET /domains, GET /domains/{domain}/visits
        let (st, _, dom_redir) = send_json(
            &client,
            Method::PATCH,
            &format!("{api_base}/domains/redirects"),
            Some("admin-key"),
            Some(json!({
                "domain": format!("{ver}.links.test"),
                "baseUrlRedirect": format!("https://home.example.com/{ver}")
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(dom_redir["baseUrlRedirect"], format!("https://home.example.com/{ver}"));

        let (st, _, domains_res) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/domains"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(
            domains_res["domains"]["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["domain"] == format!("{ver}.links.test"))
        );

        let (st, _, dom_visits) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/domains/DEFAULT/visits"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_ne!(dom_visits["visits"]["data"].as_array().unwrap().len(), 0);

        // 10. Visits endpoints: GET /visits, GET /visits/orphan, GET /visits/non-orphan, DELETE /visits/orphan
        let (st, _, v_stats) =
            send_json(&client, Method::GET, &format!("{api_base}/visits"), Some("admin-key"), None)
                .await;
        assert_eq!(st, StatusCode::OK);
        assert!(v_stats["visits"]["nonOrphanVisits"]["total"].as_u64().unwrap() >= 2);
        assert!(v_stats["visits"]["orphanVisits"]["total"].as_u64().unwrap() >= 1);

        let (st, _, v_orphan) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/visits/orphan?type=invalid_short_url"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_ne!(v_orphan["visits"]["data"].as_array().unwrap().len(), 0);

        let (st, _, v_non_orphan) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/visits/non-orphan"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_ne!(v_non_orphan["visits"]["data"].as_array().unwrap().len(), 0);

        // 11. GET /mercure-info
        let (st, _, mercure_info) = send_json(
            &client,
            Method::GET,
            &format!("{api_base}/mercure-info"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(mercure_info["mercureHubUrl"], "https://hub.example.com/.well-known/mercure");
        assert!(mercure_info["token"].as_str().is_some_and(|t| !t.is_empty()));

        // 12. Threshold deletion protection -> 422 invalid-short-url-deletion
        let (st, hdrs, err_422) = send_json(
            &client,
            Method::DELETE,
            &format!("{api_base}/short-urls/{slug}"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_problem_json(
            st,
            &hdrs,
            &err_422,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid-short-url-deletion",
        );
        assert_eq!(err_422["threshold"], 2);

        // Delete short URL visits, orphan visits, tag, and short URL cleanly
        let (st, _, del_su_visits) = send_json(
            &client,
            Method::DELETE,
            &format!("{api_base}/short-urls/{slug}/visits"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(del_su_visits["deletedVisits"], 2);

        let (st, _, del_orphan) = send_json(
            &client,
            Method::DELETE,
            &format!("{api_base}/visits/orphan"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(del_orphan["deletedVisits"].as_u64().unwrap() >= 1);

        let (st, _, _) = send_json(
            &client,
            Method::DELETE,
            &format!("{api_base}/tags?tags[]={renamed_tag}"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        let (st, _, _) = send_json(
            &client,
            Method::DELETE,
            &format!("{api_base}/short-urls/{slug}"),
            Some("admin-key"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
    }

    // Verify RFC 7807 error matrix
    let (st, hdrs, body) = send_json(
        &client,
        Method::GET,
        &format!("{}/rest/v3/short-urls", server.base_url),
        None,
        None,
    )
    .await;
    assert_problem_json(st, &hdrs, &body, StatusCode::UNAUTHORIZED, "missing-authentication");
    assert_eq!(body["expectedHeaders"], json!(["X-Api-Key"]));

    let (st, hdrs, body) = send_json(
        &client,
        Method::GET,
        &format!("{}/rest/v3/short-urls/shorten?longUrl=https://example.com", server.base_url),
        None,
        None,
    )
    .await;
    assert_problem_json(st, &hdrs, &body, StatusCode::UNAUTHORIZED, "missing-authentication");
    assert_eq!(body["param"], "apiKey");

    let (st, hdrs, body) = send_json(
        &client,
        Method::GET,
        &format!("{}/rest/v3/short-urls", server.base_url),
        Some("wrong-key"),
        None,
    )
    .await;
    assert_problem_json(st, &hdrs, &body, StatusCode::UNAUTHORIZED, "invalid-api-key");

    let (st, hdrs, body) = send_json(
        &client,
        Method::GET,
        &format!("{}/rest/v3/short-urls/does-not-exist", server.base_url),
        Some("admin-key"),
        None,
    )
    .await;
    assert_problem_json(st, &hdrs, &body, StatusCode::NOT_FOUND, "short-url-not-found");

    let (st, hdrs, body) = send_json(
        &client,
        Method::GET,
        &format!("{}/rest/v3/tags/no-such-tag/visits", server.base_url),
        Some("admin-key"),
        None,
    )
    .await;
    assert_problem_json(st, &hdrs, &body, StatusCode::NOT_FOUND, "tag-not-found");

    let (st, hdrs, body) = send_json(
        &client,
        Method::GET,
        &format!("{}/rest/v3/domains/no-such.domain/visits", server.base_url),
        Some("admin-key"),
        None,
    )
    .await;
    assert_problem_json(st, &hdrs, &body, StatusCode::NOT_FOUND, "domain-not-found");
}

#[tokio::test]
async fn roles_filtering_sorting_pagination_and_base_path_parity() {
    let mut cfg = test_sqlite_config();
    cfg.server.base_path = "/api-prefix".to_string();
    cfg.base_path = "/api-prefix".to_string();
    cfg.cors.allow_origin = CorsAllowOrigin::Any;

    let db = setup_sqlite_pool(None).await;
    seed_api_key(&db, "admin-key", "admin", Vec::new()).await;

    // Expired & disabled keys
    db.api_keys()
        .create(&ApiKeyMeta::from_params(
            Some("expired-key".to_string()),
            Some("expired".to_string()),
            Some(Utc::now() - Duration::minutes(5)),
            Vec::new(),
        ))
        .await
        .unwrap();
    db.api_keys()
        .create(&ApiKeyMeta::from_params(
            Some("disabled-key".to_string()),
            Some("disabled".to_string()),
            None,
            Vec::new(),
        ))
        .await
        .unwrap();
    db.api_keys().disable_by_name("disabled").await.unwrap();

    // 3 role-scoped keys
    seed_api_key(&db, "author-key", "author", vec![RoleDefinition::authored_short_urls()]).await;
    let dom = db.domains().get_or_create("s.test").await.unwrap();
    seed_api_key(
        &db,
        "domain-key",
        "dom-only",
        vec![RoleDefinition::domain_specific(dom.id, "s.test")],
    )
    .await;
    seed_api_key(&db, "no-orphan-key", "no-orphan", vec![RoleDefinition::no_orphan_visits()]).await;

    let server = spawn_shlink(cfg, db).await;
    let client = Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let v3 = format!("{}/api-prefix/rest/v3", server.base_url);

    // Expired & disabled keys fail with 401 invalid-api-key
    for bad in ["expired-key", "disabled-key"] {
        let (st, hdrs, body) =
            send_json(&client, Method::GET, &format!("{v3}/short-urls"), Some(bad), None).await;
        assert_problem_json(st, &hdrs, &body, StatusCode::UNAUTHORIZED, "invalid-api-key");
    }

    // Create 12 short URLs as admin to verify pagination default = 10 -> 2 pages
    for i in 0..12 {
        let tags = if i % 2 == 0 { json!(["even", "batch"]) } else { json!(["odd", "batch"]) };
        let (st, _, created) = send_json(
            &client,
            Method::POST,
            &format!("{v3}/short-urls"),
            Some("admin-key"),
            Some(json!({
                "longUrl": format!("https://example.com/item-{i:02}"),
                "customSlug": format!("item-{i:02}"),
                "tags": tags
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(created["shortUrl"], format!("http://localhost:8080/api-prefix/item-{i:02}"));
    }

    let (st, _, page1) = send_json(
        &client,
        Method::GET,
        &format!("{v3}/short-urls?orderBy=shortCode-ASC"),
        Some("admin-key"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(page1["shortUrls"]["pagination"]["currentPage"], 1);
    assert_eq!(page1["shortUrls"]["pagination"]["pagesCount"], 2);
    assert_eq!(page1["shortUrls"]["pagination"]["itemsPerPage"], 10);
    assert_eq!(page1["shortUrls"]["pagination"]["itemsInCurrentPage"], 10);
    assert_eq!(page1["shortUrls"]["pagination"]["totalItems"], 12);
    assert_eq!(page1["shortUrls"]["data"][0]["shortCode"], "item-00");

    let (st, _, page2) = send_json(
        &client,
        Method::GET,
        &format!("{v3}/short-urls?page=2&orderBy=shortCode-ASC"),
        Some("admin-key"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(page2["shortUrls"]["pagination"]["itemsInCurrentPage"], 2);
    assert_eq!(page2["shortUrls"]["data"][0]["shortCode"], "item-10");

    // Tag conflict 409 on PUT /tags
    let (st, hdrs, err_409) = send_json(
        &client,
        Method::PUT,
        &format!("{v3}/tags"),
        Some("admin-key"),
        Some(json!({ "oldName": "even", "newName": "odd" })),
    )
    .await;
    assert_problem_json(st, &hdrs, &err_409, StatusCode::CONFLICT, "tag-conflict");

    // Author creates own link, cannot see admin's 12 links, and gets 403 on tag write
    let (st, _, _) = send_json(
        &client,
        Method::POST,
        &format!("{v3}/short-urls"),
        Some("author-key"),
        Some(
            json!({ "longUrl": "https://author.example", "customSlug": "mine", "tags": ["mine"] }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, author_list) =
        send_json(&client, Method::GET, &format!("{v3}/short-urls"), Some("author-key"), None)
            .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(author_list["shortUrls"]["pagination"]["totalItems"], 1);
    assert_eq!(author_list["shortUrls"]["data"][0]["shortCode"], "mine");

    let (st, hdrs, err_403) = send_json(
        &client,
        Method::DELETE,
        &format!("{v3}/tags?tags[]=mine"),
        Some("author-key"),
        None,
    )
    .await;
    assert_problem_json(st, &hdrs, &err_403, StatusCode::FORBIDDEN, "forbidden-tag-operation");

    // DOMAIN_SPECIFIC forces domain s.test and hides other domains
    let (st, _, dom_su) = send_json(
        &client,
        Method::POST,
        &format!("{v3}/short-urls"),
        Some("domain-key"),
        Some(json!({
            "longUrl": "https://dom.example",
            "customSlug": "dom-only",
            "domain": "spoofed.example"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dom_su["domain"], "s.test");

    let (st, _, dom_list) =
        send_json(&client, Method::GET, &format!("{v3}/domains"), Some("domain-key"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dom_list["domains"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(dom_list["domains"]["data"][0]["domain"], "s.test");

    // Trigger orphan visit under BASE_PATH and verify NO_ORPHAN_VISITS sees 0
    let orphan_resp =
        client.get(format!("{}/api-prefix/missing-slug", server.base_url)).send().await.unwrap();
    assert_eq!(orphan_resp.status(), StatusCode::NOT_FOUND);

    let (st, _, admin_orphans) =
        send_json(&client, Method::GET, &format!("{v3}/visits/orphan"), Some("admin-key"), None)
            .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(admin_orphans["visits"]["data"].as_array().unwrap().len(), 1);

    let (st, _, no_orphan_list) = send_json(
        &client,
        Method::GET,
        &format!("{v3}/visits/orphan"),
        Some("no-orphan-key"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(no_orphan_list["visits"]["data"].as_array().unwrap().len(), 0);

    // DELETE /visits/orphan with NO_ORPHAN_VISITS role returns 200 {"deletedVisits": 0} & preserves orphan visits
    let (st, _, del_no_orphan) = send_json(
        &client,
        Method::DELETE,
        &format!("{v3}/visits/orphan"),
        Some("no-orphan-key"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del_no_orphan["deletedVisits"], 0);

    let (st, _, admin_orphans_after) =
        send_json(&client, Method::GET, &format!("{v3}/visits/orphan"), Some("admin-key"), None)
            .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(admin_orphans_after["visits"]["data"].as_array().unwrap().len(), 1);

    let _ = Arc::strong_count(&Arc::new(0));
}

#[tokio::test]
async fn validation_default_domain_scoping_shorten_auth_and_concurrent_sqlite_writes() {
    let dir = TempDirGuard::new("shlink_rest_regressions");
    let db_path = dir.path().join("concurrent.sqlite");

    let mut cfg = test_sqlite_config();
    cfg.url_shortener.multi_segment_slugs_enabled = true;
    cfg.db = DbConfig {
        driver: DbDriver::Sqlite,
        host: String::new(),
        port: None,
        user: String::new(),
        password: String::new(),
        name: db_path.to_string_lossy().to_string(),
        unix_socket: None,
        use_encryption: false,
        tls_ca: None,
    };

    let db = DatabasePool::connect(&cfg.db).await.expect("connect file sqlite");
    db.migrate(None).await.expect("migrate file sqlite");
    seed_api_key(&db, "admin-key", "admin", Vec::new()).await;

    let server = spawn_shlink(cfg, db).await;
    let client = Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let v3 = format!("{}/rest/v3", server.base_url);

    // 1. Invalid orderBy and shortCodeLength < 4 return 400 invalid-data
    for invalid_url in [
        format!("{v3}/short-urls?orderBy=longUrl-BOGUS"),
        format!("{v3}/short-urls?orderBy=shortCode-UP"),
        format!("{v3}/tags?orderBy=tag-UP"),
        format!("{v3}/tags/stats?orderBy=tag-UP"),
    ] {
        let (st, hdrs, body) =
            send_json(&client, Method::GET, &invalid_url, Some("admin-key"), None).await;
        assert_problem_json(st, &hdrs, &body, StatusCode::BAD_REQUEST, "invalid-data");
    }

    let (st, hdrs, body) = send_json(
        &client,
        Method::POST,
        &format!("{v3}/short-urls"),
        Some("admin-key"),
        Some(json!({ "longUrl": "https://example.com/short", "shortCodeLength": 3 })),
    )
    .await;
    assert_problem_json(st, &hdrs, &body, StatusCode::BAD_REQUEST, "invalid-data");

    // 2. Default-domain vs custom-domain visit scoping with DEFAULT_DOMAIN ("localhost:8080")
    let (st, _, _) = send_json(
        &client,
        Method::POST,
        &format!("{v3}/short-urls"),
        Some("admin-key"),
        Some(json!({
            "longUrl": "https://example.com/def",
            "customSlug": "def-only",
            "tags": ["scope-tag"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send_json(
        &client,
        Method::POST,
        &format!("{v3}/short-urls"),
        Some("admin-key"),
        Some(json!({
            "longUrl": "https://example.com/cust",
            "customSlug": "cust-only",
            "domain": "custom.scope.test",
            "tags": ["scope-tag"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let r_def = client.get(format!("{}/def-only", server.base_url)).send().await.unwrap();
    assert_eq!(r_def.status(), StatusCode::FOUND);
    let r_cust = client
        .get(format!("{}/cust-only", server.base_url))
        .header(header::HOST, "custom.scope.test")
        .send()
        .await
        .unwrap();
    assert_eq!(r_cust.status(), StatusCode::FOUND);

    let (st, _, dom_visits) = send_json(
        &client,
        Method::GET,
        &format!("{v3}/domains/localhost:8080/visits"),
        Some("admin-key"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dom_visits["visits"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(dom_visits["visits"]["data"][0]["redirectUrl"], "https://example.com/def");

    let (st, _, tag_def_visits) = send_json(
        &client,
        Method::GET,
        &format!("{v3}/tags/scope-tag/visits?domain=localhost:8080"),
        Some("admin-key"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tag_def_visits["visits"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(tag_def_visits["visits"]["data"][0]["redirectUrl"], "https://example.com/def");

    let (st, _, non_orphan_def) = send_json(
        &client,
        Method::GET,
        &format!("{v3}/visits/non-orphan?domain=localhost:8080"),
        Some("admin-key"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(non_orphan_def["visits"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(non_orphan_def["visits"]["data"][0]["redirectUrl"], "https://example.com/def");

    // 3. Multi-segment slug ending in /short-urls/shorten requires X-Api-Key
    let (st, _, _) = send_json(
        &client,
        Method::POST,
        &format!("{v3}/short-urls"),
        Some("admin-key"),
        Some(json!({
            "longUrl": "https://example.com/tricky-slug",
            "customSlug": "short-urls/shorten"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, hdrs, unauthed_tricky) =
        send_json(&client, Method::GET, &format!("{v3}/short-urls/short-urls/shorten"), None, None)
            .await;
    assert_problem_json(
        st,
        &hdrs,
        &unauthed_tricky,
        StatusCode::UNAUTHORIZED,
        "missing-authentication",
    );
    assert_eq!(unauthed_tricky["expectedHeaders"], json!(["X-Api-Key"]));

    let (st, _, authed_tricky) = send_json(
        &client,
        Method::GET,
        &format!("{v3}/short-urls/short-urls/shorten"),
        Some("admin-key"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(authed_tricky["shortCode"], "short-urls/shorten");

    // 4. Concurrent 50 HTTP POST /rest/v3/short-urls requests against file-backed SQLite -> zero SQLITE_BUSY 500s
    let mut join_set = tokio::task::JoinSet::new();
    for i in 0..50 {
        let c = client.clone();
        let url = format!("{v3}/short-urls");
        join_set.spawn(async move {
            let resp = c
                .post(&url)
                .header("X-Api-Key", "admin-key")
                .json(&json!({
                    "longUrl": format!("https://example.com/concurrent/{i}"),
                    "customSlug": format!("conc-{i:02}"),
                    "tags": ["concurrent", if i % 2 == 0 { "even" } else { "odd" }]
                }))
                .send()
                .await
                .expect("send concurrent POST");
            (i, resp.status())
        });
    }
    while let Some(res) = join_set.join_next().await {
        let (i, status) = res.expect("join task");
        assert_eq!(status, StatusCode::OK, "concurrent create #{i} failed with {status}");
    }
}
