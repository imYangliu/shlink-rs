#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use chrono::{Duration, Utc};
use reqwest::{Client, StatusCode, header};
use serde_json::Value;
use shlink_core::config::{AppConfig, DbConfig, DbDriver, UrlShortenerConfig};
use shlink_core::{
    ALL_ITEMS_PER_PAGE, ApiKeyMeta, CoreError, ListShortUrlsParams, OrderDirection, Ordering,
    RedirectCondition, RedirectConditionType, RoleDefinition, SetShortUrlRedirectRule,
    ShortUrlCreationInput, ShortUrlIdentifier, ShortUrlMode, ShortUrlOrderableField, TagsMode,
    VisitLocationDto, VisitType, Visitor, validate_short_url_creation,
};
use shlink_db::{DatabasePool, DbError, RecordVisitInput};
use shlink_e2e::{spawn_shlink, test_sqlite_config};

async fn execute_ddl(admin: &DatabasePool, sql: &str) {
    match admin {
        DatabasePool::Postgres(p) => {
            sqlx::raw_sql(sql).execute(p).await.unwrap();
        }
        DatabasePool::Mysql(p) | DatabasePool::Maria(p) => {
            sqlx::raw_sql(sql).execute(p).await.unwrap();
        }
        DatabasePool::Mssql(p) => {
            let mut conn = p.get().await.unwrap();
            conn.simple_query(sql).await.unwrap().into_results().await.unwrap();
        }
        DatabasePool::Sqlite(_) => unreachable!(),
    }
}

async fn run_parity_suite_for_db(mut base_cfg: AppConfig, mut db_cfg: DbConfig) {
    let driver = db_cfg.driver;
    // Ignore incoming database names. Only a successful exclusive CREATE establishes
    // ownership. No path through the test can reset or drop a supplied database.
    let name = format!("shlink_e2e_{}", uuid::Uuid::new_v4().simple());
    let admin = if driver == DbDriver::Sqlite {
        db_cfg.name = ":memory:".into();
        None
    } else {
        db_cfg.name = match driver {
            DbDriver::Postgres => "postgres",
            DbDriver::Mssql => "master",
            _ => "mysql",
        }
        .into();
        let maintenance = DatabasePool::connect(&db_cfg).await.expect("maintenance database");
        let mut sql = format!("CREATE DATABASE {name}");
        if matches!(driver, DbDriver::Mysql | DbDriver::Maria) {
            sql.push_str(" CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci");
        }
        execute_ddl(&maintenance, &sql).await;
        eprintln!("Provisioned isolated {driver} database {name}");
        db_cfg.name.clone_from(&name);
        Some(maintenance)
    };
    let pool = DatabasePool::connect(&db_cfg)
        .await
        .unwrap_or_else(|e| panic!("connect failed for {driver}: {e}"));

    // 1. Idempotent migrations
    pool.migrate(None).await.unwrap_or_else(|e| panic!("migrate 1 failed for {driver}: {e}"));
    pool.migrate(None).await.unwrap_or_else(|e| panic!("migrate 2 failed for {driver}: {e}"));
    pool.ping().await.unwrap_or_else(|e| panic!("ping failed for {driver}: {e}"));

    // 2. API key creation + duplicate conflict
    let admin_key = pool
        .api_keys()
        .create(&ApiKeyMeta::from_params(
            Some("parity-admin-key".to_string()),
            Some("parity-admin".to_string()),
            None,
            Vec::new(),
        ))
        .await
        .expect("create admin key");

    let dup_err = pool
        .api_keys()
        .create(&ApiKeyMeta::from_params(
            Some("other-raw".to_string()),
            Some("parity-admin".to_string()),
            None,
            Vec::new(),
        ))
        .await
        .expect_err("duplicate api key name");
    assert!(matches!(dup_err, DbError::Core(CoreError::ApiKeyConflict(_))));

    // Exercise the driver constraint, bypassing the repository name pre-check.
    let repeated = ApiKeyMeta::from_params(
        Some("parity-admin-key".into()),
        Some("distinct-name".into()),
        None,
        vec![],
    );
    assert!(matches!(
        pool.api_keys().create(&repeated).await,
        Err(DbError::Core(CoreError::ApiKeyConflict(_)))
    ));
    // 3. Case-sensitive short codes & default-domain uniqueness & domain fallback
    let url_cfg = UrlShortenerConfig::default();
    let create_default = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://default.parity.test/AbC".to_string(),
            custom_slug: Some("AbC".to_string()),
            tags: vec!["Rust".to_string(), "Parity".to_string()],
            title: Some("Alpha Default".to_string()),
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    let default_su = pool.short_urls().create(&create_default, None).await.expect("create default");

    // Duplicate default-domain slug must fail even with domain_id IS NULL
    let dup_slug = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://dup.parity.test".to_string(),
            custom_slug: Some("AbC".to_string()),
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    let dup_slug_err = pool.short_urls().create(&dup_slug, None).await.expect_err("dup slug");
    assert!(matches!(
        dup_slug_err,
        DbError::Core(CoreError::NonUniqueSlug { ref slug, domain: None }) if slug == "AbC"
    ));

    // Same slug on custom domain succeeds; different casing "abc" also succeeds on default domain in strict mode
    let create_dom = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://brand.parity.test/AbC".to_string(),
            custom_slug: Some("AbC".to_string()),
            domain: Some("brand.test".to_string()),
            tags: vec!["parity".to_string(), "brand".to_string()],
            title: Some("Brand Domain".to_string()),
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    let dom_su = pool.short_urls().create(&create_dom, None).await.expect("create domain row");

    let create_lower = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://lower.parity.test/abc".to_string(),
            custom_slug: Some("abc".to_string()),
            tags: vec!["lower".to_string()],
            title: Some("Lowercase".to_string()),
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    let lower_su =
        pool.short_urls().create(&create_lower, None).await.expect("create lowercase row");

    // Strict lookup distinguishes AbC vs abc; Loose lookup matches
    assert!(
        pool.short_urls()
            .find_one_with_domain_fallback(
                &ShortUrlIdentifier::new("ABC", None),
                ShortUrlMode::Strict
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        pool.short_urls()
            .find_one_with_domain_fallback(
                &ShortUrlIdentifier::new("ABC", None),
                ShortUrlMode::Loose
            )
            .await
            .unwrap()
            .is_some()
    );

    // Domain fallback prefers brand.test over default-domain row, and other.test falls back to default
    let resolved_brand = pool
        .short_urls()
        .find_one_with_domain_fallback(
            &ShortUrlIdentifier::new("AbC", Some("brand.test".to_string())),
            ShortUrlMode::Strict,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved_brand.id, dom_su.id);

    let resolved_fallback = pool
        .short_urls()
        .find_one_with_domain_fallback(
            &ShortUrlIdentifier::new("AbC", Some("other.test".to_string())),
            ShortUrlMode::Strict,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved_fallback.id, default_su.id);

    // 4. Concurrent & sequential visit slot upserts (short_url_visits_counts + orphan_visits_counts)
    let loc = VisitLocationDto::new(
        "Madrid".to_string(),
        "ES".to_string(),
        "Spain".to_string(),
        40.4165,
        -3.7026,
        "Madrid".to_string(),
        "Europe/Madrid".to_string(),
    );
    let visit_futs = (0..8).map(|i| {
        let p = pool.clone();
        let su_id = if i < 5 { default_su.id } else { dom_su.id };
        let ua = if i % 3 == 0 { "Googlebot/2.1" } else { "Mozilla/5.0" };
        let loc_opt = if i == 0 { Some(loc.clone()) } else { None };
        async move {
            p.visits()
                .record_visit(&RecordVisitInput {
                    short_url_id: Some(su_id),
                    visit_type: VisitType::ValidShortUrl,
                    visitor: Visitor::from_params(
                        ua,
                        "",
                        Some("1.2.3.4"),
                        "https://parity.test/AbC",
                        loc_opt,
                        Some("https://default.parity.test/AbC"),
                    ),
                    date: Utc::now() - Duration::seconds(i64::from(i)),
                })
                .await
                .expect("record concurrent visit");
        }
    });
    futures_util::future::join_all(visit_futs).await;

    pool.visits()
        .record_visit(&RecordVisitInput {
            short_url_id: None,
            visit_type: VisitType::InvalidShortUrl,
            visitor: Visitor::from_params(
                "Mozilla/5.0",
                "",
                Some("9.9.9.9"),
                "https://parity.test/missing",
                None,
                None,
            ),
            date: Utc::now(),
        })
        .await
        .expect("record orphan visit");

    let global_stats = pool.visits().get_stats(None).await.expect("global stats");
    assert_eq!(global_stats.non_orphan_visits.total, 8, "driver={driver}");
    assert_eq!(global_stats.orphan_visits.total, 1, "driver={driver}");

    // 5. Tag filtering (any/all/excludeTags), searchTerm, pagination & ordering
    let (all_tags_match, _) = pool
        .short_urls()
        .list(
            &ListShortUrlsParams {
                tags: vec!["rust".to_string(), "parity".to_string()],
                tags_mode: TagsMode::All,
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(all_tags_match.len(), 1);
    assert_eq!(all_tags_match[0].id, default_su.id);

    let (any_tags_match, _) = pool
        .short_urls()
        .list(
            &ListShortUrlsParams {
                tags: vec!["rust".to_string(), "brand".to_string()],
                tags_mode: TagsMode::Any,
                exclude_tags: vec!["lower".to_string()],
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(any_tags_match.len(), 2);

    let (ordered_by_visits, pag) = pool
        .short_urls()
        .list(
            &ListShortUrlsParams {
                items_per_page: ALL_ITEMS_PER_PAGE,
                order_by: Ordering::new(ShortUrlOrderableField::Visits, OrderDirection::Desc),
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(pag.total_items, 3);
    assert_eq!(ordered_by_visits[0].id, default_su.id);
    assert_eq!(ordered_by_visits[0].visits_summary.total, 5);
    assert_eq!(ordered_by_visits[1].id, dom_su.id);
    assert_eq!(ordered_by_visits[1].visits_summary.total, 3);
    assert_eq!(ordered_by_visits[2].id, lower_su.id);
    assert_eq!(ordered_by_visits[2].visits_summary.total, 0);

    // Case-insensitive searchTerm
    let (searched, _) = pool
        .short_urls()
        .list(
            &ListShortUrlsParams {
                search_term: Some("BRAND DOMAIN".to_string()),
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(searched.len(), 1);
    assert_eq!(searched[0].id, dom_su.id);

    // 6. Redirect rules set & replace
    let rules = pool
        .redirect_rules()
        .set_rules(
            default_su.id,
            &[SetShortUrlRedirectRule {
                long_url: "https://ios.parity.test/app".to_string(),
                conditions: vec![RedirectCondition {
                    condition_type: RedirectConditionType::Device,
                    match_key: None,
                    match_value: Some("ios".to_string()),
                }],
            }],
        )
        .await
        .unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(pool.redirect_rules().list_rules(default_su.id).await.unwrap().len(), 1);

    // 7. REST parity roundtrip against this DB backend
    base_cfg.db = db_cfg;
    let server = spawn_shlink(base_cfg, pool.clone()).await;
    let client = Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();

    let rest_list: Value = client
        .get(format!("{}/rest/v3/short-urls?tags[]=parity&orderBy=visits-DESC", server.base_url))
        .header("X-Api-Key", "parity-admin-key")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rest_list["shortUrls"]["data"].as_array().unwrap().len(), 2);

    let redir = client
        .get(format!("{}/AbC", server.base_url))
        .header(header::USER_AGENT, "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)")
        .send()
        .await
        .unwrap();
    assert_eq!(redir.status(), StatusCode::FOUND);
    assert_eq!(redir.headers().get(header::LOCATION).unwrap(), "https://ios.parity.test/app");

    // 8. Regression checks: supplementary-plane UTF-8 emoji title (512 emoji = 1024 UTF-16 code units),
    //    literal `%` in searchTerm, and findIfExists domain/tag isolation
    let emoji_title = "🚀".repeat(512);
    let emoji_input = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://emoji.parity.test/launch".to_string(),
            custom_slug: Some("emoji512".to_string()),
            title: Some(emoji_title.clone()),
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    let emoji_su = pool.short_urls().create(&emoji_input, None).await.expect("create emoji512");
    assert_eq!(emoji_su.title.as_deref(), Some(emoji_title.as_str()));
    let emoji_fetched = pool
        .short_urls()
        .find_one(&ShortUrlIdentifier::new("emoji512", None), None)
        .await
        .unwrap()
        .expect("fetch emoji512");
    assert_eq!(emoji_fetched.title.as_deref(), Some(emoji_title.as_str()));

    let pct_match = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://sale.parity.test/100".to_string(),
            custom_slug: Some("pct-yes".to_string()),
            title: Some("100% discount".to_string()),
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    pool.short_urls().create(&pct_match, None).await.unwrap();

    let pct_non_match = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://sale.parity.test/word".to_string(),
            custom_slug: Some("pct-no".to_string()),
            title: Some("100percent".to_string()),
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    pool.short_urls().create(&pct_non_match, None).await.unwrap();

    let (pct_results, _) = pool
        .short_urls()
        .list(
            &ListShortUrlsParams {
                search_term: Some("100%".to_string()),
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(pct_results.len(), 1, "driver={driver} searchTerm '100%' matched {pct_results:?}");
    assert_eq!(pct_results[0].short_code, "pct-yes");

    // PHP omits absent domain and tag predicates, returning the earliest match.
    let same_long_url = "https://findifexists.parity.test/shared";
    let custom_dom_tagged = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: same_long_url.to_string(),
            custom_slug: Some("fie-dom".to_string()),
            domain: Some("brand.test".to_string()),
            tags: vec!["scoped".to_string()],
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    let fie_dom = pool.short_urls().create(&custom_dom_tagged, None).await.unwrap();

    let default_tagged = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: same_long_url.to_string(),
            custom_slug: Some("fie-tag".to_string()),
            tags: vec!["scoped".to_string()],
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    let fie_tag = pool.short_urls().create(&default_tagged, None).await.unwrap();

    let mut plain_fie = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: same_long_url.to_string(),
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &url_cfg,
    )
    .unwrap();
    plain_fie.find_if_exists = true;
    let fie_plain = pool.short_urls().create(&plain_fie, None).await.unwrap();
    assert_eq!(fie_plain.id, fie_dom.id);
    assert_ne!(fie_plain.id, fie_tag.id);
    let mut plain_fie_repeat = plain_fie;
    plain_fie_repeat.find_if_exists = true;
    let fie_reused = pool.short_urls().create(&plain_fie_repeat, None).await.unwrap();
    assert_eq!(fie_reused.id, fie_plain.id);

    let _ = (admin_key, RoleDefinition::no_orphan_visits(), Arc::new(0));
    drop(client);
    drop(server);
    if let Some(maintenance) = admin {
        match &pool {
            DatabasePool::Postgres(p) => p.close().await,
            DatabasePool::Mysql(p) | DatabasePool::Maria(p) => p.close().await,
            _ => {}
        }
        drop(pool);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        execute_ddl(&maintenance, &format!("DROP DATABASE {name}")).await;
    }
}

fn parse_db_url_override(driver: DbDriver, url_var: &str) -> Option<DbConfig> {
    let raw = std::env::var(url_var).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = reqwest::Url::parse(trimmed).unwrap_or_else(|e| panic!("invalid {url_var}: {e}"));
    Some(DbConfig {
        driver,
        host: parsed.host_str().unwrap_or("127.0.0.1").to_string(),
        port: parsed.port().or_else(|| driver.default_port()),
        user: parsed.username().to_string(),
        password: parsed.password().unwrap_or("").to_string(),
        name: String::new(),
        unix_socket: None,
        use_encryption: false,
        tls_ca: None,
    })
}

fn docker_matrix_configs() -> Vec<DbConfig> {
    let all_dbs = std::env::var("SHLINK_E2E_ALL_DBS")
        .is_ok_and(|v| matches!(v.as_str(), "1" | "true" | "TRUE"));
    let host = std::env::var("SHLINK_TEST_DB_HOST")
        .or_else(|_| std::env::var("DB_HOST"))
        .unwrap_or_else(|_| "127.0.0.1".to_string());

    let mut out = Vec::new();
    if let Some(pg) = parse_db_url_override(DbDriver::Postgres, "SHLINK_TEST_POSTGRES_URL") {
        out.push(pg);
    } else if all_dbs {
        out.push(DbConfig {
            driver: DbDriver::Postgres,
            host: host.clone(),
            port: Some(5434),
            user: "postgres".to_string(),
            password: "root".to_string(),
            name: "shlink".to_string(),
            unix_socket: None,
            use_encryption: false,
            tls_ca: None,
        });
    }

    if let Some(my) = parse_db_url_override(DbDriver::Mysql, "SHLINK_TEST_MYSQL_URL") {
        out.push(my);
    } else if all_dbs {
        out.push(DbConfig {
            driver: DbDriver::Mysql,
            host: host.clone(),
            port: Some(3307),
            user: "root".to_string(),
            password: "root".to_string(),
            name: "shlink".to_string(),
            unix_socket: None,
            use_encryption: false,
            tls_ca: None,
        });
    }

    if let Some(ma) = parse_db_url_override(DbDriver::Maria, "SHLINK_TEST_MARIADB_URL") {
        out.push(ma);
    } else if all_dbs {
        out.push(DbConfig {
            driver: DbDriver::Maria,
            host: host.clone(),
            port: Some(3308),
            user: "root".to_string(),
            password: "root".to_string(),
            name: "shlink".to_string(),
            unix_socket: None,
            use_encryption: false,
            tls_ca: None,
        });
    }

    if let Some(ms) = parse_db_url_override(DbDriver::Mssql, "SHLINK_TEST_MSSQL_URL") {
        out.push(ms);
    } else if all_dbs {
        out.push(DbConfig {
            driver: DbDriver::Mssql,
            host,
            port: Some(1433),
            user: "sa".to_string(),
            password: "Passw0rd!".to_string(),
            name: "shlink".to_string(),
            unix_socket: None,
            use_encryption: false,
            tls_ca: None,
        });
    }

    if all_dbs {
        assert_eq!(out.len(), 4, "all external drivers required");
    }
    out
}

#[tokio::test]
async fn sqlite_and_configured_five_database_matrix_parity() {
    let base_cfg = test_sqlite_config();
    run_parity_suite_for_db(base_cfg.clone(), base_cfg.db.clone()).await;

    for db_cfg in docker_matrix_configs() {
        eprintln!(
            "Running 5-DB parity suite against {} ({}:{})",
            db_cfg.driver,
            db_cfg.host,
            db_cfg.port.unwrap_or(0)
        );
        run_parity_suite_for_db(base_cfg.clone(), db_cfg).await;
    }
}
