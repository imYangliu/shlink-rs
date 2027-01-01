#![allow(clippy::too_many_lines)]

use std::collections::HashMap;
use std::io::Write;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, Redirect};
use axum::routing::{get, post};
use axum::{Form, Router};
use chrono::{TimeZone, Utc};
use flate2::Compression;
use flate2::write::GzEncoder;
use futures_util::StreamExt;
use lapin::options::{BasicAckOptions, BasicConsumeOptions};
use lapin::types::FieldTable;
use lapin::{Connection, ConnectionProperties};
use reqwest::Client;
use serde_json::{Value, json};
use shlink_core::ImportSource;
use shlink_core::config::{
    MatomoConfig, MercureConfig, MercureVersion, RabbitMqConfig, RedisConfig, WebhookConfig,
    WebhookEndpoint,
};
use shlink_core::short_url::ShortUrlStringifier;
use shlink_core::visit::{VisitLocationDto, VisitType};
use shlink_e2e::{TestGeoEntry, build_minimal_geolite_mmdb, setup_sqlite_pool, spawn_router};
use shlink_integrations::{
    GeoIpReader, GeoLiteDownloader, MatomoClient, MatomoVisitData, MercurePublisher,
    RabbitMqPublisher, RedisClient, TitleResolver, WebhookDispatcher, WebhookEventKind,
    WebhookPayload, build_mercure_info, compute_hmac_signature, parse_import,
};
use tar::Builder;
use tokio::sync::Mutex;
use uuid::Uuid;

#[tokio::test]
async fn matomo_webhooks_and_title_resolver_mock_http_e2e() {
    let matomo_calls = Arc::new(Mutex::new(Vec::<HashMap<String, String>>::new()));
    let hook_attempts = Arc::new(AtomicUsize::new(0));
    let hook_payloads = Arc::new(Mutex::new(Vec::<(HeaderMap, Vec<u8>)>::new()));

    let matomo_calls_clone = matomo_calls.clone();
    let hook_attempts_clone = hook_attempts.clone();
    let hook_payloads_clone = hook_payloads.clone();

    let mock = Router::new()
        .route(
            "/matomo.php",
            post(move |Form(form): Form<Vec<(String, String)>>| {
                let calls = matomo_calls_clone.clone();
                async move {
                    let map: HashMap<String, String> = form.into_iter().collect();
                    let fail = map.get("url").is_some_and(|u| u.contains("fail"));
                    calls.lock().await.push(map);
                    if fail { StatusCode::INTERNAL_SERVER_ERROR } else { StatusCode::NO_CONTENT }
                }
            }),
        )
        .route(
            "/webhook-flaky",
            post(move |headers: HeaderMap, body: Bytes| {
                let attempts = hook_attempts_clone.clone();
                let payloads = hook_payloads_clone.clone();
                async move {
                    let n = attempts.fetch_add(1, Ordering::SeqCst) + 1;
                    payloads.lock().await.push((headers, body.to_vec()));
                    if n == 1 { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::OK }
                }
            }),
        )
        .route("/redirect-page", get(|| async { Redirect::temporary("/final-page") }))
        .route(
            "/final-page",
            get(|| async {
                Html("<html><head><title>Shlink &amp; Rust Guide</title></head><body>ok</body></html>")
            }),
        );

    let mock_server = spawn_router(mock).await;

    // 1. Matomo single track + batch backfill
    let matomo_cfg = MatomoConfig {
        enabled: true,
        base_url: Some(mock_server.base_url.clone()),
        site_id: Some("7".to_string()),
        api_token: Some("matomo-token".to_string()),
        visit_type_dimension_id: Some(1),
        is_orphan_dimension_id: Some(2),
        visit_domain_dimension_id: Some(3),
    };
    let matomo =
        MatomoClient::new(matomo_cfg, ShortUrlStringifier::from_config("s.test", true, ""))
            .unwrap();
    let dt = Utc.with_ymd_and_hms(2026, 4, 10, 9, 0, 0).unwrap();
    let ok_visit = MatomoVisitData {
        visit_type: VisitType::ValidShortUrl,
        is_orphan: false,
        short_code: Some("rust".to_string()),
        domain: None,
        short_url_title: Some("Rust".to_string()),
        visited_url: Some("https://s.test/rust".to_string()),
        user_agent: "Mozilla/5.0".to_string(),
        referer: "https://ref.test".to_string(),
        date: dt,
        location: Some(VisitLocationDto::new(
            "Madrid".to_string(),
            "ES".to_string(),
            "Spain".to_string(),
            40.4,
            -3.7,
            "Madrid".to_string(),
            "Europe/Madrid".to_string(),
        )),
        ip_address: Some("1.2.3.4".to_string()),
    };
    let fail_visit = MatomoVisitData {
        visit_type: VisitType::BaseUrl,
        is_orphan: true,
        short_code: None,
        domain: None,
        short_url_title: None,
        visited_url: Some("https://s.test/fail".to_string()),
        user_agent: String::new(),
        referer: String::new(),
        date: dt,
        location: None,
        ip_address: None,
    };

    let batch = matomo.send_visits_batch(vec![ok_visit, fail_visit], |_, _| {}).await;
    assert_eq!(batch.successful_visits, 1);
    assert_eq!(batch.failed_visits, 1);
    let recorded = matomo_calls.lock().await;
    assert_eq!(recorded[0].get("idsite").map(String::as_str), Some("7"));
    assert_eq!(recorded[0].get("dimension1").map(String::as_str), Some("valid_short_url"));
    assert_eq!(recorded[0].get("country").map(String::as_str), Some("es"));
    drop(recorded);

    // 2. Webhook retries + HMAC-SHA256 signature
    let dispatcher = WebhookDispatcher::new(WebhookConfig {
        endpoints: vec![WebhookEndpoint {
            url: format!("{}/webhook-flaky", mock_server.base_url),
            secret: Some("whsec_e2e".to_string()),
        }],
    })
    .unwrap()
    .with_retry_base_delay(Duration::from_millis(5));

    let failures =
        dispatcher.dispatch(WebhookEventKind::VisitCreated, json!({ "shortCode": "rust" })).await;
    assert!(failures.is_empty(), "expected retry to succeed: {failures:?}");
    assert_eq!(hook_attempts.load(Ordering::SeqCst), 2);

    let captured_hooks = hook_payloads.lock().await;
    let (hdrs, body) = captured_hooks.last().unwrap();
    let expected_sig = compute_hmac_signature("whsec_e2e", body).unwrap();
    assert_eq!(hdrs.get("x-shlink-signature").unwrap().to_str().unwrap(), expected_sig);
    assert_eq!(hdrs.get("user-agent").unwrap().to_str().unwrap(), "Shlink-RS");
    let parsed_hook: WebhookPayload = serde_json::from_slice(body).unwrap();
    assert_eq!(parsed_hook.event, WebhookEventKind::VisitCreated);

    // 3. The production title resolver must refuse loopback.
    let resolver = TitleResolver::new().unwrap();
    let html_title =
        resolver.resolve_title(&format!("{}/redirect-page", mock_server.base_url)).await;
    assert!(html_title.is_none());
}

#[tokio::test]
async fn url_importers_and_geolite_downloader_e2e() {
    // 1. Importers across all 4 formats (Shlink JSON, CSV, Bitly JSON/CSV, Yourls JSON/CSV)
    let shlink_json = r#"{
      "shortUrls": [{
        "longUrl": "https://shlink.io/docs",
        "shortCode": "sdocs",
        "tags": ["Docs", "Shlink"],
        "title": "Shlink Docs",
        "redirectRules": [{
          "longUrl": "https://shlink.io/mobile",
          "conditions": [{ "type": "device", "matchValue": "mobile" }]
        }],
        "visits": [{
          "referer": "https://google.com",
          "userAgent": "Mozilla/5.0",
          "date": "2026-01-10T10:00:00+00:00"
        }]
      }],
      "orphanVisits": [{
        "referer": "",
        "userAgent": "curl/8.0",
        "date": "2026-01-10T11:00:00+00:00",
        "visitedUrl": "https://s.test/nope",
        "type": "invalid_short_url"
      }]
    }"#;
    let res_shlink = parse_import(&ImportSource::Shlink, shlink_json).unwrap();
    assert_eq!(res_shlink.shlink_urls.len(), 1);
    assert_eq!(res_shlink.shlink_urls[0].redirect_rules.len(), 1);
    assert_eq!(res_shlink.shlink_urls[0].visits.len(), 1);
    assert_eq!(res_shlink.orphan_visits.len(), 1);

    let csv_raw = "longUrl,shortCode,tags,domain,title\nhttps://csv.example/a,c1,\"tag1,tag2\",c.test,Title A\n";
    let res_csv = parse_import(&ImportSource::Csv, csv_raw).unwrap();
    assert_eq!(res_csv.shlink_urls[0].short_code, "c1");
    assert_eq!(res_csv.shlink_urls[0].domain.as_deref(), Some("c.test"));

    let bitly_json =
        r#"{"links":[{"id":"bit.ly/b1","long_url":"https://bitly.example/1","tags":["Social"]}]}"#;
    let res_bitly = parse_import(&ImportSource::Bitly, bitly_json).unwrap();
    assert_eq!(res_bitly.shlink_urls[0].short_code, "b1");
    assert_eq!(res_bitly.shlink_urls[0].domain, None);

    let yourls_csv = "keyword,url,title,timestamp\ny1,https://yourls.example/1,Yourls 1,2026-01-01T00:00:00+00:00\n";
    let res_yourls = parse_import(&ImportSource::Yourls, yourls_csv).unwrap();
    assert_eq!(res_yourls.shlink_urls[0].short_code, "y1");

    // Persist imported item into SQLite & verify idempotent lookup
    let pool = setup_sqlite_pool(None).await;
    let created = pool
        .short_urls()
        .create_imported(&res_shlink.shlink_urls[0], shlink_core::ShortUrlMode::Strict)
        .await
        .unwrap();
    let found = pool
        .short_urls()
        .find_by_imported_url("shlink", "sdocs", None)
        .await
        .unwrap()
        .expect("imported short URL found");
    assert_eq!(found.id, created.id);

    // 2. GeoLiteDownloader fetches tar.gz and writes valid .mmdb readable by GeoIpReader
    let mmdb_bytes = build_minimal_geolite_mmdb(&[TestGeoEntry {
        cidr_ip: Ipv4Addr::new(198, 51, 100, 0),
        prefix_len: 24,
        country_code: "ES",
        country_name: "Spain",
        region_name: "Madrid",
        city_name: "Madrid",
        timezone: "Europe/Madrid",
        latitude: 40.4165,
        longitude: -3.7026,
    }]);

    let mut tar_buf = Vec::new();
    {
        let mut builder = Builder::new(&mut tar_buf);
        let mut header = tar::Header::new_gnu();
        header.set_size(mmdb_bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(
                &mut header,
                "GeoLite2-City_Test/GeoLite2-City.mmdb",
                mmdb_bytes.as_slice(),
            )
            .unwrap();
        builder.finish().unwrap();
    }
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&tar_buf).unwrap();
    let tar_gz = gz.finish().unwrap();

    let geo_app = Router::new().route(
        "/geolite",
        get(move |State(bytes): State<Vec<u8>>| async move { (StatusCode::OK, bytes) })
            .with_state(tar_gz),
    );
    let geo_server = spawn_router(geo_app).await;

    let tmp_dir = std::env::temp_dir().join(format!("shlink_geo_dl_{}", Uuid::new_v4()));
    let dest = tmp_dir.join("GeoLite2-City.mmdb");
    let downloader = GeoLiteDownloader::with_url_template(format!(
        "{}/geolite?key={{KEY}}",
        geo_server.base_url
    ))
    .unwrap();
    downloader.download_to_path("test-license", &dest).await.unwrap();

    let reader = GeoIpReader::from_file(&dest).unwrap();
    let loc = reader.resolve_ip_str("198.51.100.10").unwrap().unwrap();
    assert_eq!(loc.country_code, "ES");
    assert_eq!(loc.city_name, "Madrid");
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn live_docker_redis_rabbitmq_and_mercure_integrations() {
    let enabled = std::env::var("SHLINK_E2E_INTEGRATIONS")
        .is_ok_and(|v| matches!(v.as_str(), "1" | "true" | "TRUE"));
    if !enabled {
        eprintln!(
            "Skipping live Docker integration test (set SHLINK_E2E_INTEGRATIONS=1 to enable)"
        );
        return;
    }

    let host = std::env::var("INTEGRATIONS_HOST")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .expect("INTEGRATIONS_HOST required with SHLINK_E2E_INTEGRATIONS=1");

    // 1. Live Redis (cache, distributed lock, and real Pub/Sub receipt)
    let redis_url = format!("redis://{host}:6380");
    let redis_cfg = RedisConfig {
        cache_namespace: format!("shlink_e2e_{}", Uuid::new_v4()),
        servers: vec![redis_url.clone()],
        pub_sub_enabled: true,
        ..RedisConfig::default()
    };
    let redis_client = RedisClient::connect(redis_cfg).await.expect("connect live redis");

    redis_client.set_ex("k1", "v1", 15).await.unwrap();
    assert_eq!(redis_client.get("k1").await.unwrap().as_deref(), Some("v1"));
    assert!(redis_client.delete("k1").await.unwrap());

    let lock_token =
        redis_client.acquire_lock("geo-lock", Duration::from_secs(5)).await.unwrap().unwrap();
    assert!(redis_client.acquire_lock("geo-lock", Duration::from_secs(5)).await.unwrap().is_none());
    assert!(!redis_client.release_lock("geo-lock", "wrong").await.unwrap());
    assert!(redis_client.release_lock("geo-lock", &lock_token).await.unwrap());

    let raw_client = redis::Client::open(redis_url).unwrap();
    let mut pubsub = raw_client.get_async_pubsub().await.unwrap();
    let channel = format!("https://shlink.io/new-visit/{}", Uuid::new_v4());
    pubsub.subscribe(&channel).await.unwrap();
    let mut msg_stream = pubsub.into_on_message();

    let receivers =
        redis_client.publish(&channel, &json!({ "shortCode": "redis1" })).await.unwrap();
    assert!(receivers >= 1);
    let msg = tokio::time::timeout(Duration::from_secs(5), msg_stream.next())
        .await
        .expect("redis pubsub timeout")
        .expect("redis pubsub message");
    let payload: String = msg.get_payload().unwrap();
    let parsed: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(parsed["shortCode"], "redis1");

    // 2. Live RabbitMQ (publish + real AMQP consumer receipt)
    let amqp_cfg = RabbitMqConfig {
        enabled: true,
        host: host.clone(),
        port: 5673,
        user: "rabbit".to_string(),
        password: "rabbit".to_string(),
        vhost: "/".to_string(),
        use_ssl: false,
    };
    let publisher = RabbitMqPublisher::connect(amqp_cfg.clone()).await.expect("connect rabbitmq");
    let topic = format!("shlink.e2e.{}", Uuid::new_v4());
    publisher.publish(&topic, &json!({ "shortCode": "rabbit1" })).await.unwrap();

    let amqp_uri = shlink_integrations::build_amqp_uri(&amqp_cfg).unwrap();
    let consumer_conn =
        Connection::connect(&amqp_uri, ConnectionProperties::default()).await.unwrap();
    let consumer_chan = consumer_conn.create_channel().await.unwrap();
    let mut consumer = consumer_chan
        .basic_consume(
            &topic,
            "shlink_e2e_consumer",
            BasicConsumeOptions::default(),
            FieldTable::default(),
        )
        .await
        .unwrap();

    let delivery = tokio::time::timeout(Duration::from_secs(5), consumer.next())
        .await
        .expect("rabbitmq consume timeout")
        .expect("delivery option")
        .expect("delivery ok");
    let payload: Value = serde_json::from_slice(&delivery.data).unwrap();
    assert_eq!(delivery.exchange.as_str(), topic);
    assert_eq!(delivery.routing_key.as_str(), "");
    assert_eq!(payload, json!({"shortCode":"rabbit1"}));
    delivery.ack(BasicAckOptions::default()).await.unwrap();

    // 3. Live Mercure (publish with publisher JWT + SSE subscriber receipt with subscriber JWT)
    let mercure_url = format!("http://{host}:3080");
    let mercure_cfg = MercureConfig {
        enabled: true,
        public_hub_url: Some(mercure_url.clone()),
        internal_hub_url: Some(mercure_url.clone()),
        jwt_secret: Some("mercure_jwt_key_long_enough_to_avoid_error".to_string()),
        version: MercureVersion::Stable,
    };
    let info = build_mercure_info(&mercure_cfg).unwrap();
    let mercure_pub = MercurePublisher::new(&mercure_cfg).unwrap();
    let mercure_topic = format!("https://shlink.io/new-visit/{}", Uuid::new_v4());

    let http = Client::new();
    let mut sse_resp = http
        .get(&info.mercure_hub_url)
        .query(&[("match", mercure_topic.as_str())])
        .bearer_auth(&info.token)
        .send()
        .await
        .expect("connect mercure SSE");
    assert_eq!(sse_resp.status(), StatusCode::OK);

    // Give the Mercure hub a brief moment to register the SSE subscription, then publish
    tokio::time::sleep(Duration::from_millis(150)).await;
    mercure_pub.publish(&mercure_topic, &json!({ "shortCode": "mercure1" })).await.unwrap();

    let mut received_buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(Some(chunk))) =
            tokio::time::timeout(Duration::from_secs(2), sse_resp.chunk()).await
        {
            received_buf.push_str(&String::from_utf8_lossy(&chunk));
            if received_buf.contains("mercure1") {
                break;
            }
        }
    }
    assert!(received_buf.contains("mercure1"), "expected mercure SSE payload, got: {received_buf}");
}

#[tokio::test]
async fn importers_utf8_bom_host_port_and_blackhole_fail_fast() {
    // 1. UTF-8 BOM (\u{feff}) handled across Shlink JSON, CSV, Bitly JSON/CSV, and Yourls JSON/CSV
    let bom_shlink = "\u{feff}{\"shortUrls\":[{\"longUrl\":\"https://bom.example/sh\",\"shortCode\":\"bomsh\"}]}";
    assert_eq!(
        parse_import(&ImportSource::Shlink, bom_shlink).unwrap().shlink_urls[0].short_code,
        "bomsh"
    );

    let bom_csv = "\u{feff}longUrl,shortCode\nhttps://bom.example/csv,bomcsv\n";
    assert_eq!(
        parse_import(&ImportSource::Csv, bom_csv).unwrap().shlink_urls[0].short_code,
        "bomcsv"
    );

    let bom_bitly_json = "\u{feff}{\"links\":[{\"id\":\"https://go.example.com:8443/bport\",\"long_url\":\"https://bom.example/bitly\"}]}";
    let bitly_res = parse_import(&ImportSource::Bitly, bom_bitly_json).unwrap();
    assert_eq!(bitly_res.shlink_urls[0].domain.as_deref(), Some("go.example.com:8443"));
    assert_eq!(bitly_res.shlink_urls[0].short_code, "bport");

    let bom_bitly_csv =
        "\u{feff}link,long_url\ngo.example.com:8443/bcsv,https://bom.example/bcsv\n";
    let bitly_csv_res = parse_import(&ImportSource::Bitly, bom_bitly_csv).unwrap();
    assert_eq!(bitly_csv_res.shlink_urls[0].domain.as_deref(), Some("go.example.com:8443"));
    assert_eq!(bitly_csv_res.shlink_urls[0].short_code, "bcsv");

    let bom_yourls_json = "\u{feff}[{\"keyword\":\"byj\",\"url\":\"https://bom.example/yj\"}]";
    assert_eq!(
        parse_import(&ImportSource::Yourls, bom_yourls_json).unwrap().shlink_urls[0].short_code,
        "byj"
    );

    let bom_yourls_csv = "\u{feff}keyword,url\nbyc,https://bom.example/yc\n";
    assert_eq!(
        parse_import(&ImportSource::Yourls, bom_yourls_csv).unwrap().shlink_urls[0].short_code,
        "byc"
    );

    // 2. Silent blackhole Redis & RabbitMQ fail fast (< 4s) without hanging
    let redis_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redis_addr = redis_listener.local_addr().unwrap();
    let _redis_blackhole = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = redis_listener.accept().await {
            held.push(stream);
        }
    });

    let started_redis = std::time::Instant::now();
    let redis_res = RedisClient::connect(RedisConfig {
        servers: vec![format!("redis://{redis_addr}")],
        ..RedisConfig::default()
    })
    .await;
    let redis_elapsed = started_redis.elapsed();
    assert!(redis_res.is_err(), "expected blackhole Redis to fail");
    assert!(redis_elapsed < Duration::from_secs(4), "Redis connect took {redis_elapsed:?}");

    let amqp_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let amqp_addr = amqp_listener.local_addr().unwrap();
    let _amqp_blackhole = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = amqp_listener.accept().await {
            held.push(stream);
        }
    });

    let started_amqp = std::time::Instant::now();
    let amqp_res = RabbitMqPublisher::connect(RabbitMqConfig {
        enabled: true,
        host: amqp_addr.ip().to_string(),
        port: amqp_addr.port(),
        user: "guest".to_string(),
        password: "guest".to_string(),
        vhost: "/".to_string(),
        use_ssl: false,
    })
    .await;
    let amqp_elapsed = started_amqp.elapsed();
    assert!(amqp_res.is_err(), "expected blackhole RabbitMQ to fail");
    assert!(amqp_elapsed < Duration::from_secs(4), "RabbitMQ connect took {amqp_elapsed:?}");
}
