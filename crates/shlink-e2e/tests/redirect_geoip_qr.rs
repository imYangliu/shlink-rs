#![allow(clippy::too_many_lines)]

use std::net::Ipv4Addr;
use std::sync::Arc;

use chrono::{Duration, Utc};
use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use shlink_core::NotFoundRedirectConfig;
use shlink_core::config::{ExtraPathMode, RedirectCacheVisibility, RedirectStatus};
use shlink_db::DatabasePool;
use shlink_e2e::{
    TestGeoEntry, build_minimal_geolite_mmdb, seed_api_key, setup_sqlite_pool, spawn_router,
    spawn_shlink, test_sqlite_config,
};
use shlink_integrations::GeoIpReader;
use shlink_rest::{AppState, build_router};
use tokio::sync::RwLock;

fn no_redirect_client() -> Client {
    Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

#[tokio::test]
async fn redirect_status_codes_cache_control_and_domain_fallback() {
    for (status_cfg, expected_status, expect_cache_ctrl) in [
        (RedirectStatus::Status301, StatusCode::MOVED_PERMANENTLY, Some("public,max-age=120")),
        (RedirectStatus::Status302, StatusCode::FOUND, None),
        (RedirectStatus::Status307, StatusCode::TEMPORARY_REDIRECT, None),
        (RedirectStatus::Status308, StatusCode::PERMANENT_REDIRECT, Some("public,max-age=120")),
    ] {
        let mut cfg = test_sqlite_config();
        cfg.redirect.status_code = status_cfg;
        cfg.redirect.cache_lifetime = 120;
        cfg.redirect.cache_visibility = RedirectCacheVisibility::Public;

        let db = setup_sqlite_pool(None).await;
        seed_api_key(&db, "admin-key", "admin", Vec::new()).await;
        let server = spawn_shlink(cfg, db).await;
        let client = no_redirect_client();

        // Create default-domain link and custom-domain link with same slug "promo"
        let r1 = client
            .post(format!("{}/rest/v3/short-urls", server.base_url))
            .header("X-Api-Key", "admin-key")
            .json(&json!({ "longUrl": "https://default.example/promo", "customSlug": "promo" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);

        let r2 = client
            .post(format!("{}/rest/v3/short-urls", server.base_url))
            .header("X-Api-Key", "admin-key")
            .json(&json!({
                "longUrl": "https://brand.example/promo",
                "customSlug": "promo",
                "domain": "brand.test"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);

        // Host: brand.test hits custom-domain target
        let resp_brand = client
            .get(format!("{}/promo", server.base_url))
            .header(header::HOST, "brand.test")
            .send()
            .await
            .unwrap();
        assert_eq!(resp_brand.status(), expected_status);
        assert_eq!(
            resp_brand.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("https://brand.example/promo")
        );
        assert_eq!(
            resp_brand.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
            expect_cache_ctrl
        );

        // Host: other.test falls back to default-domain target
        let resp_fallback = client
            .get(format!("{}/promo", server.base_url))
            .header(header::HOST, "other.test")
            .send()
            .await
            .unwrap();
        assert_eq!(resp_fallback.status(), expected_status);
        assert_eq!(
            resp_fallback.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("https://default.example/promo")
        );
    }
}

#[tokio::test]
async fn all_11_redirect_condition_types_and_geolite_mmdb_lookup() {
    let mmdb_bytes = build_minimal_geolite_mmdb(&[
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
    let geo_reader = GeoIpReader::from_bytes(mmdb_bytes).expect("valid test mmdb");
    let mut cfg = test_sqlite_config();
    cfg.geolite.strategies = vec![
        shlink_core::config::GeolocationStrategy::Cloudflare,
        shlink_core::config::GeolocationStrategy::GeoLite2,
    ];
    cfg.server.trusted_proxies = vec!["127.0.0.1".into()];
    let db = setup_sqlite_pool(None).await;
    seed_api_key(&db, "admin-key", "admin", Vec::new()).await;

    let state = AppState::new(Arc::new(cfg), db.clone())
        .with_geoip(Arc::new(RwLock::new(Some(geo_reader))));
    let server = spawn_router(build_router(state)).await;
    let client = no_redirect_client();

    // Create a short URL that carries rules exercising all 11 condition types in priority order
    let create = client
        .post(format!("{}/rest/v3/short-urls", server.base_url))
        .header("X-Api-Key", "admin-key")
        .json(&json!({
            "longUrl": "https://fallback.example/default",
            "customSlug": "rules11",
            "forwardQuery": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create.status(), StatusCode::OK);

    let future = (Utc::now() + Duration::days(2)).to_rfc3339();
    let past = (Utc::now() - Duration::days(2)).to_rfc3339();
    let expired_before = (Utc::now() - Duration::days(1)).to_rfc3339();
    let future_after = (Utc::now() + Duration::days(1)).to_rfc3339();

    let set_rules = client
        .post(format!("{}/rest/v3/short-urls/rules11/redirect-rules", server.base_url))
        .header("X-Api-Key", "admin-key")
        .json(&json!({
            "redirectRules": [
                // 1. GeoIP city name (Madrid via 198.51.100.x)
                {
                    "longUrl": "https://madrid.example/es",
                    "conditions": [
                        { "type": "geolocation-city-name", "matchKey": null, "matchValue": "Madrid" }
                    ]
                },
                // 2. GeoIP country code (JP via 203.0.113.x)
                {
                    "longUrl": "https://japan.example/jp",
                    "conditions": [
                        { "type": "geolocation-country-code", "matchKey": null, "matchValue": "JP" }
                    ]
                },
                // 3. IP wildcard (11.*.33.*)
                {
                    "longUrl": "https://ip-wildcard.example/ip",
                    "conditions": [
                        { "type": "ip-address", "matchKey": null, "matchValue": "11.*.33.*" }
                    ]
                },
                // 4. Query param exact + before-date
                {
                    "longUrl": "https://promo.example/spring",
                    "conditions": [
                        { "type": "query-param", "matchKey": "promo", "matchValue": "spring" },
                        { "type": "before-date", "matchKey": null, "matchValue": future }
                    ]
                },
                // 5. Valueless query param
                {
                    "longUrl": "https://valueless.example/debug",
                    "conditions": [
                        { "type": "valueless-query-param", "matchKey": "debug", "matchValue": null }
                    ]
                },
                // 6. Any-value query param
                {
                    "longUrl": "https://anyparam.example/utm",
                    "conditions": [
                        { "type": "any-value-query-param", "matchKey": "utm", "matchValue": null }
                    ]
                },
                // 7. Device + Browser + after-date
                {
                    "longUrl": "https://android-chrome.example/app",
                    "conditions": [
                        { "type": "device", "matchKey": null, "matchValue": "android" },
                        { "type": "browser", "matchKey": null, "matchValue": "chrome" },
                        { "type": "after-date", "matchKey": null, "matchValue": past }
                    ]
                },
                // 8. Language (q >= 0.9)
                {
                    "longUrl": "https://french.example/fr",
                    "conditions": [
                        { "type": "language", "matchKey": null, "matchValue": "fr" }
                    ]
                },
                // 9. Non-matching date gates (must be skipped)
                {
                    "longUrl": "https://never.example",
                    "conditions": [
                        { "type": "before-date", "matchKey": null, "matchValue": expired_before }
                    ]
                },
                {
                    "longUrl": "https://never2.example",
                    "conditions": [
                        { "type": "after-date", "matchKey": null, "matchValue": future_after }
                    ]
                }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(set_rules.status(), StatusCode::OK);

    // Case 1: GeoIP city Madrid -> 198.51.100.42
    let r = client
        .get(format!("{}/rules11", server.base_url))
        .header("X-Forwarded-For", "198.51.100.42")
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers().get(header::LOCATION).unwrap(), "https://madrid.example/es");

    // Case 2: GeoIP country JP -> 203.0.113.9
    let r = client
        .get(format!("{}/rules11", server.base_url))
        .header("X-Forwarded-For", "203.0.113.9")
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers().get(header::LOCATION).unwrap(), "https://japan.example/jp");

    // Verify GeoIP location persisted on the recorded visits via REST
    let visits_resp: Value = client
        .get(format!("{}/rest/v3/short-urls/rules11/visits", server.base_url))
        .header("X-Api-Key", "admin-key")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let visits = visits_resp["visits"]["data"].as_array().unwrap();
    assert_eq!(visits.len(), 2);
    assert!(
        visits.iter().any(|v| v["visitLocation"]["countryCode"] == "ES"
            && v["visitLocation"]["cityName"] == "Madrid")
    );
    assert!(
        visits.iter().any(|v| v["visitLocation"]["countryCode"] == "JP"
            && v["visitLocation"]["cityName"] == "Tokyo")
    );

    // The trusted proxy wins over the MMDB, except for unknown country sentinels.
    for (country, expected) in [
        ("JP", "https://japan.example/jp"),
        ("XX", "https://madrid.example/es"),
        ("T1", "https://madrid.example/es"),
    ] {
        let r = client
            .get(format!("{}/rules11", server.base_url))
            .header("X-Forwarded-For", "198.51.100.42")
            .header("cf-ipcountry", country)
            .send()
            .await
            .unwrap();
        assert_eq!(r.headers()[header::LOCATION], expected);
    }

    // Case 3: Wildcard IP 11.22.33.44
    let r = client
        .get(format!("{}/rules11", server.base_url))
        .header("X-Forwarded-For", "11.22.33.44")
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers().get(header::LOCATION).unwrap(), "https://ip-wildcard.example/ip");

    // Case 4: query-param + before-date
    let r = client.get(format!("{}/rules11?promo=spring", server.base_url)).send().await.unwrap();
    assert_eq!(r.headers().get(header::LOCATION).unwrap(), "https://promo.example/spring");

    // Case 5: valueless-query-param
    let r = client.get(format!("{}/rules11?debug", server.base_url)).send().await.unwrap();
    assert_eq!(r.headers().get(header::LOCATION).unwrap(), "https://valueless.example/debug");

    // Case 6: any-value-query-param
    let r = client.get(format!("{}/rules11?utm=newsletter", server.base_url)).send().await.unwrap();
    assert_eq!(r.headers().get(header::LOCATION).unwrap(), "https://anyparam.example/utm");

    // Case 7: device=android + browser=chrome + after-date
    let r = client
        .get(format!("{}/rules11", server.base_url))
        .header(
            header::USER_AGENT,
            "Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 Chrome/126.0.0.0 Mobile Safari/537.36",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers().get(header::LOCATION).unwrap(), "https://android-chrome.example/app");

    // Case 8: Accept-Language fr;q=0.95 matches, while fr;q=0.5 falls back to default
    let r_fr = client
        .get(format!("{}/rules11", server.base_url))
        .header(header::ACCEPT_LANGUAGE, "de-DE;q=0.8,fr-FR;q=0.95")
        .send()
        .await
        .unwrap();
    assert_eq!(r_fr.headers().get(header::LOCATION).unwrap(), "https://french.example/fr");

    let r_low_q = client
        .get(format!("{}/rules11", server.base_url))
        .header(header::ACCEPT_LANGUAGE, "en-US,fr;q=0.5")
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_low_q.headers().get(header::LOCATION).unwrap(),
        "https://fallback.example/default"
    );
}

#[tokio::test]
async fn qr_codes_bot_filtering_ip_anonymization_extra_path_robots_and_orphan_redirects() {
    // 1. Test IP anonymization & bot filtering & extra-path modes + orphan redirects
    let mut cfg = test_sqlite_config();
    cfg.server.trusted_proxies = vec!["127.0.0.1".into()];
    cfg.url_shortener.extra_path_mode = ExtraPathMode::Append;
    cfg.tracking.anonymize_remote_addr = true;
    cfg.tracking.disable_track_param = Some("notrack".to_string());
    cfg.tracking.disable_tracking_from = vec!["172.16.0.0/12".to_string()];
    cfg.not_found_redirects = NotFoundRedirectConfig {
        base_url_redirect: Some("https://home.example.com/{DOMAIN}".to_string()),
        regular_404_redirect: Some("https://notfound.example.com/{ORIGINAL_PATH}".to_string()),
        invalid_short_url_redirect: Some("https://invalid.example.com/{ORIGINAL_PATH}".to_string()),
    };

    let db = setup_sqlite_pool(None).await;
    seed_api_key(&db, "admin-key", "admin", Vec::new()).await;
    let server = spawn_shlink(cfg, db.clone()).await;
    let client = no_redirect_client();

    let created = client
        .post(format!("{}/rest/v3/short-urls", server.base_url))
        .header("X-Api-Key", "admin-key")
        .json(&json!({
            "longUrl": "https://docs.example.com/base?ref=sh",
            "customSlug": "qrtest",
            "crawlable": true,
            "forwardQuery": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);

    // QR Code PNG / SVG / WEBP with custom color, bgColor, size, margin, errorCorrection, roundBlockSize
    let png = client
        .get(format!(
            "{}/qrtest/qr-code?format=png&size=150&margin=4&errorCorrection=H&color=%23112233&bgColor=%23fafafa&roundBlockSize=true",
            server.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(png.status(), StatusCode::OK);
    assert_eq!(png.headers().get(header::CONTENT_TYPE).unwrap(), "image/png");
    let png_bytes = png.bytes().await.unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let svg = client
        .get(format!(
            "{}/qrtest/qr-code?format=svg&size=220&margin=5&color=%23ff0000&bgColor=%2300ff00&roundBlockSize=false",
            server.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(svg.status(), StatusCode::OK);
    assert_eq!(svg.headers().get(header::CONTENT_TYPE).unwrap(), "image/svg+xml");
    let svg_text = svg.text().await.unwrap();
    assert!(svg_text.contains("<svg"));
    assert!(svg_text.contains("#ff0000"));
    assert!(svg_text.contains("#00ff00"));

    let webp = client
        .get(format!("{}/qrtest/qr-code?format=webp&size=100", server.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(webp.status(), StatusCode::OK);
    assert_eq!(webp.headers().get(header::CONTENT_TYPE).unwrap(), "image/webp");
    let webp_bytes = webp.bytes().await.unwrap();
    assert!(webp_bytes.starts_with(b"RIFF"));
    assert_eq!(&webp_bytes[8..12], b"WEBP");

    // 404 on unknown short code QR
    let missing_qr = client.get(format!("{}/nope/qr-code", server.base_url)).send().await.unwrap();
    assert_eq!(missing_qr.status(), StatusCode::NOT_FOUND);

    // Human visit + bot visit + suppressed tracking (?notrack=1 and 172.16.0.0/12)
    let r_human = client
        .get(format!("{}/qrtest/extra/path?k=v", server.base_url))
        .header(header::USER_AGENT, "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_0)")
        .header("X-Forwarded-For", "8.8.4.4")
        .send()
        .await
        .unwrap();
    assert_eq!(r_human.status(), StatusCode::FOUND);
    assert_eq!(
        r_human.headers().get(header::LOCATION).unwrap(),
        "https://docs.example.com/base/extra/path?ref=sh&k=v"
    );

    let r_bot = client
        .get(format!("{}/qrtest/track", server.base_url))
        .header(header::USER_AGENT, "Googlebot/2.1 (+http://www.google.com/bot.html)")
        .header("X-Forwarded-For", "66.249.66.1")
        .send()
        .await
        .unwrap();
    assert_eq!(r_bot.status(), StatusCode::OK);
    assert_eq!(r_bot.headers().get(header::CONTENT_TYPE).unwrap(), "image/gif");
    assert!(r_bot.bytes().await.unwrap().starts_with(b"GIF89a"));

    let _ = client
        .get(format!("{}/qrtest?notrack=1", server.base_url))
        .header("X-Forwarded-For", "9.9.9.9")
        .send()
        .await
        .unwrap();
    let _ = client
        .get(format!("{}/qrtest", server.base_url))
        .header("X-Forwarded-For", "172.20.1.5")
        .send()
        .await
        .unwrap();

    // Verify anonymized IPs in SQLite visits table (last octet zeroed to .0)
    let DatabasePool::Sqlite(ref sqlite) = db else {
        panic!("expected sqlite");
    };
    let ips: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT remote_addr FROM visits WHERE short_url_id IS NOT NULL ORDER BY id ASC",
    )
    .fetch_all(sqlite)
    .await
    .unwrap();
    assert_eq!(ips, vec![Some("8.8.4.0".to_string()), Some("66.249.66.0".to_string())]);

    // Bot vs non-bot summary via REST
    let summary: Value = client
        .get(format!("{}/rest/v3/short-urls/qrtest", server.base_url))
        .header("X-Api-Key", "admin-key")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(summary["visitsSummary"], json!({ "total": 2, "nonBots": 1, "bots": 1 }));

    // Robots.txt crawlable check
    let robots = client.get(format!("{}/robots.txt", server.base_url)).send().await.unwrap();
    assert_eq!(robots.status(), StatusCode::OK);
    let robots_txt = robots.text().await.unwrap();
    assert!(robots_txt.contains("Allow: /qrtest"));
    assert!(robots_txt.contains("Disallow: /"));

    // Orphan redirects: base_url, invalid_short_url, regular_404 (multi-segment path when disabled)
    let base_r = client
        .get(format!("{}/", server.base_url))
        .header(header::HOST, "custom.test")
        .send()
        .await
        .unwrap();
    assert_eq!(
        base_r.headers().get(header::LOCATION).unwrap(),
        "https://home.example.com/custom.test"
    );

    let inv_r = client.get(format!("{}/unknown-code", server.base_url)).send().await.unwrap();
    assert_eq!(
        inv_r.headers().get(header::LOCATION).unwrap(),
        "https://invalid.example.com/unknown-code"
    );

    let reg_404 =
        client.get(format!("{}/multi/segment/404", server.base_url)).send().await.unwrap();
    assert_eq!(
        reg_404.headers().get(header::LOCATION).unwrap(),
        "https://notfound.example.com/multi/segment/404"
    );

    let orphan_visits: Value = client
        .get(format!("{}/rest/v3/visits/orphan", server.base_url))
        .header("X-Api-Key", "admin-key")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let types: Vec<&str> = orphan_visits["visits"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["type"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"base_url"));
    assert!(types.contains(&"invalid_short_url"));
    assert!(types.contains(&"regular_404"));

    // 2. Test ExtraPathMode::Ignore and ROBOTS_ALLOW_ALL_SHORT_URLS=true
    let mut cfg_ignore = test_sqlite_config();
    cfg_ignore.url_shortener.extra_path_mode = ExtraPathMode::Ignore;
    cfg_ignore.robots.allow_all_short_urls = true;
    cfg_ignore.robots.user_agents = vec!["Googlebot".to_string()];

    let db2 = setup_sqlite_pool(None).await;
    seed_api_key(&db2, "admin-key", "admin", Vec::new()).await;
    let server2 = spawn_shlink(cfg_ignore, db2).await;

    client
        .post(format!("{}/rest/v3/short-urls", server2.base_url))
        .header("X-Api-Key", "admin-key")
        .json(&json!({ "longUrl": "https://ignored-extra.example/root", "customSlug": "ign" }))
        .send()
        .await
        .unwrap();

    let ignored_r =
        client.get(format!("{}/ign/some/extra/path", server2.base_url)).send().await.unwrap();
    assert_eq!(ignored_r.status(), StatusCode::FOUND);
    assert_eq!(
        ignored_r.headers().get(header::LOCATION).unwrap(),
        "https://ignored-extra.example/root"
    );

    let allow_all_robots =
        client.get(format!("{}/robots.txt", server2.base_url)).send().await.unwrap();
    let allow_all_txt = allow_all_robots.text().await.unwrap();
    assert!(allow_all_txt.contains("User-agent: Googlebot"));
    assert!(allow_all_txt.contains("Disallow: /rest/"));
}

#[tokio::test]
async fn trusted_proxies_enforced_over_tcp_connect_info_and_concurrent_max_visits() {
    // 1. Spoofed X-Forwarded-For from untrusted 127.0.0.1 is ignored when TRUSTED_PROXIES=10.0.0.1
    let mut cfg_untrusted = test_sqlite_config();
    cfg_untrusted.server.trusted_proxies = vec!["10.0.0.1".to_string()];
    cfg_untrusted.tracking.anonymize_remote_addr = false;

    let db1 = setup_sqlite_pool(None).await;
    seed_api_key(&db1, "admin-key", "admin", Vec::new()).await;
    let server1 = spawn_shlink(cfg_untrusted, db1.clone()).await;
    let client = no_redirect_client();

    client
        .post(format!("{}/rest/v3/short-urls", server1.base_url))
        .header("X-Api-Key", "admin-key")
        .json(&json!({ "longUrl": "https://example.com/default", "customSlug": "proxy-check" }))
        .send()
        .await
        .unwrap();
    client
        .post(format!("{}/rest/v3/short-urls/proxy-check/redirect-rules", server1.base_url))
        .header("X-Api-Key", "admin-key")
        .json(&json!({
            "redirectRules": [{
                "longUrl": "https://spoofed-ip.example/hit",
                "conditions": [{ "type": "ip-address", "matchKey": null, "matchValue": "198.51.100.0/24" }]
            }]
        }))
        .send()
        .await
        .unwrap();

    let r_spoof = client
        .get(format!("{}/proxy-check", server1.base_url))
        .header("X-Forwarded-For", "198.51.100.42")
        .send()
        .await
        .unwrap();
    assert_eq!(r_spoof.status(), StatusCode::FOUND);
    assert_eq!(r_spoof.headers().get(header::LOCATION).unwrap(), "https://example.com/default");

    let DatabasePool::Sqlite(ref sqlite1) = db1 else {
        panic!("expected sqlite");
    };
    let recorded_ip: Option<String> = sqlx::query_scalar("SELECT remote_addr FROM visits LIMIT 1")
        .fetch_one(sqlite1)
        .await
        .unwrap();
    assert_eq!(recorded_ip.as_deref(), Some("127.0.0.1"));

    // When 127.0.0.1 IS in TRUSTED_PROXIES, X-Forwarded-For is honored
    let mut cfg_trusted = test_sqlite_config();
    cfg_trusted.server.trusted_proxies = vec!["127.0.0.1".to_string()];
    cfg_trusted.tracking.anonymize_remote_addr = false;

    let db2 = setup_sqlite_pool(None).await;
    seed_api_key(&db2, "admin-key", "admin", Vec::new()).await;
    let server2 = spawn_shlink(cfg_trusted, db2).await;

    client
        .post(format!("{}/rest/v3/short-urls", server2.base_url))
        .header("X-Api-Key", "admin-key")
        .json(&json!({ "longUrl": "https://example.com/default", "customSlug": "proxy-ok" }))
        .send()
        .await
        .unwrap();
    client
        .post(format!("{}/rest/v3/short-urls/proxy-ok/redirect-rules", server2.base_url))
        .header("X-Api-Key", "admin-key")
        .json(&json!({
            "redirectRules": [{
                "longUrl": "https://trusted-ip.example/hit",
                "conditions": [{ "type": "ip-address", "matchKey": null, "matchValue": "198.51.100.0/24" }]
            }]
        }))
        .send()
        .await
        .unwrap();

    let r_trusted = client
        .get(format!("{}/proxy-ok", server2.base_url))
        .header("X-Forwarded-For", "198.51.100.42")
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_trusted.headers().get(header::LOCATION).unwrap(),
        "https://trusted-ip.example/hit"
    );

    // 2. Concurrent maxVisits = 5 under 20 parallel HTTP requests -> exact 5 redirects & 15 not-found
    let cfg_max = test_sqlite_config();
    let db_max = setup_sqlite_pool(None).await;
    seed_api_key(&db_max, "admin-key", "admin", Vec::new()).await;
    let server_max = spawn_shlink(cfg_max, db_max).await;

    client
        .post(format!("{}/rest/v3/short-urls", server_max.base_url))
        .header("X-Api-Key", "admin-key")
        .json(&json!({
            "longUrl": "https://example.com/limited",
            "customSlug": "limited5",
            "maxVisits": 5
        }))
        .send()
        .await
        .unwrap();

    let mut join_set = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let c = client.clone();
        let target = format!("{}/limited5", server_max.base_url);
        join_set.spawn(async move { c.get(&target).send().await.unwrap().status() });
    }
    let mut redirects = 0usize;
    let mut not_founds = 0usize;
    while let Some(res) = join_set.join_next().await {
        match res.unwrap() {
            StatusCode::FOUND => redirects += 1,
            StatusCode::NOT_FOUND => not_founds += 1,
            other => panic!("unexpected status {other}"),
        }
    }
    assert_eq!(redirects, 5, "expected exact 5 redirects, got {redirects}");
    assert_eq!(not_founds, 15, "expected exact 15 not-founds, got {not_founds}");

    let su_info: Value = client
        .get(format!("{}/rest/v3/short-urls/limited5", server_max.base_url))
        .header("X-Api-Key", "admin-key")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(su_info["visitsSummary"]["total"], 5);
}
