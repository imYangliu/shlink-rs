#![allow(clippy::too_many_lines)]

use std::net::Ipv4Addr;
use std::path::Path;
use std::process::{Command, Output};

use clap::{CommandFactory, Parser};
use shlink_cli::Cli;
use shlink_e2e::{
    TempDirGuard, TestGeoEntry, build_minimal_geolite_mmdb, resolve_shlink_rs_binary,
};

fn run_cli(bin: &Path, db_path: &str, args: &[&str], extra_envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .env("DB_DRIVER", "sqlite")
        .env("DB_NAME", db_path)
        .env("DEFAULT_DOMAIN", "cli.test")
        .env("IS_HTTPS_ENABLED", "false")
        .env("AUTO_RESOLVE_TITLES", "false")
        .env("SKIP_INITIAL_GEOLITE_DOWNLOAD", "true");
    for (k, v) in extra_envs {
        cmd.env(k, v);
    }
    cmd.output().unwrap_or_else(|e| panic!("failed running {args:?}: {e}"))
}

fn assert_ok(out: &Output, ctx: &str) -> String {
    assert!(
        out.status.success(),
        "{ctx} failed (status={:?}):\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn parses_and_displays_help_for_all_34_subcommands() {
    let all_subcommands = [
        "serve",
        "db:ping",
        "db:create",
        "db:migrate",
        "api-key:generate",
        "api-key:initial",
        "api-key:list",
        "api-key:disable",
        "api-key:rename",
        "api-key:delete",
        "short-url:create",
        "short-url:edit",
        "short-url:resolve",
        "short-url:list",
        "short-url:delete",
        "short-url:delete-expired",
        "short-url:visits",
        "short-url:visits-delete",
        "short-url:manage-rules",
        "short-url:import",
        "tag:list",
        "tag:rename",
        "tag:delete",
        "tag:visits",
        "domain:list",
        "domain:redirects",
        "domain:visits",
        "visit:orphan",
        "visit:non-orphan",
        "visit:orphan-delete",
        "visit:download-db",
        "visit:locate",
        "integration:matomo:send-visits",
        "env-var:read",
    ];

    let cmd = Cli::command();
    let names: Vec<String> = cmd.get_subcommands().map(|s| s.get_name().to_string()).collect();
    assert_eq!(names.len(), 34);
    for sub in all_subcommands {
        assert!(names.contains(&sub.to_string()), "missing clap subcommand {sub}");
        let err = Cli::try_parse_from(["shlink-rs", sub, "--help"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelp);
    }

    // Also invoke the compiled shlink-rs binary for --help across every subcommand
    let bin = resolve_shlink_rs_binary();
    let root_help = Command::new(&bin).arg("--help").output().expect("run shlink-rs --help");
    let root_stdout = assert_ok(&root_help, "shlink-rs --help");
    for sub in all_subcommands {
        assert!(root_stdout.contains(sub), "root --help missing {sub}");
        let sub_help = Command::new(&bin).args([sub, "--help"]).output().expect("run sub --help");
        assert!(sub_help.status.success(), "{sub} --help failed");
    }
}

#[test]
fn end_to_end_cli_workflows_against_sqlite_binary() {
    let bin = resolve_shlink_rs_binary();
    let dir = TempDirGuard::new("shlink_cli_e2e_bin");
    let db_file = dir.path().join("db").join("shlink.sqlite");
    let db_str = db_file.to_string_lossy().to_string();

    // Write minimal GeoLite2 .mmdb for visit:locate
    let mmdb_path = dir.path().join("GeoLite2-City.mmdb");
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
    std::fs::write(&mmdb_path, mmdb_bytes).unwrap();
    let mmdb_str = mmdb_path.to_string_lossy().to_string();

    // 1. env-var:read & exit code 2 on invalid args/driver
    let env_out = assert_ok(
        &run_cli(&bin, &db_str, &["env-var:read", "DEFAULT_DOMAIN"], &[]),
        "env-var:read",
    );
    assert_eq!(env_out.trim(), "cli.test");

    let bad_arg = run_cli(&bin, &db_str, &["--no-such-flag"], &[]);
    assert_eq!(bad_arg.status.code(), Some(2));

    // 2. db:create, db:migrate, db:ping
    assert_ok(&run_cli(&bin, &db_str, &["db:create"], &[]), "db:create");
    assert!(db_file.exists());
    let mig = assert_ok(&run_cli(&bin, &db_str, &["db:migrate"], &[]), "db:migrate");
    assert!(mig.contains("migrations applied"));
    let ping = assert_ok(&run_cli(&bin, &db_str, &["db:ping"], &[]), "db:ping");
    assert!(ping.contains("OK: connected"));

    // 3. api-key:* lifecycle
    let init_out = assert_ok(
        &run_cli(&bin, &db_str, &["api-key:initial", "first-secret"], &[]),
        "api-key:initial",
    );
    assert!(init_out.contains("created") && !init_out.contains("first-secret"));

    let gen_out = assert_ok(
        &run_cli(
            &bin,
            &db_str,
            &["api-key:generate", "-m", "ci-bot", "-a", "-d", "links.cli.test", "-o"],
            &[],
        ),
        "api-key:generate",
    );
    assert!(gen_out.contains("AUTHORED_SHORT_URLS"));
    assert!(gen_out.contains("DOMAIN_SPECIFIC"));
    assert!(gen_out.contains("NO_ORPHAN_VISITS"));

    let list_out = assert_ok(&run_cli(&bin, &db_str, &["api-key:list"], &[]), "api-key:list");
    assert!(!list_out.contains("first-secret"));
    assert!(list_out.contains("ci-bot"));

    assert_ok(
        &run_cli(&bin, &db_str, &["api-key:rename", "ci-bot", "ci-bot-v2"], &[]),
        "api-key:rename",
    );
    assert_ok(&run_cli(&bin, &db_str, &["api-key:disable", "ci-bot-v2"], &[]), "api-key:disable");
    let enabled_only = assert_ok(
        &run_cli(&bin, &db_str, &["api-key:list", "--enabled-only"], &[]),
        "api-key:list -e",
    );
    assert!(!enabled_only.contains("ci-bot-v2"));
    assert_ok(
        &run_cli(&bin, &db_str, &["api-key:delete", "ci-bot-v2", "-f"], &[]),
        "api-key:delete",
    );

    // 4. short-url:* lifecycle
    let created = assert_ok(
        &run_cli(
            &bin,
            &db_str,
            &[
                "short-url:create",
                "https://rust-lang.org",
                "-c",
                "rust",
                "-t",
                "lang",
                "-t",
                "cli",
                "--title",
                "Rust",
                "-r",
            ],
            &[],
        ),
        "short-url:create",
    );
    assert!(created.contains("rust"));

    let resolved = assert_ok(
        &run_cli(&bin, &db_str, &["short-url:resolve", "rust"], &[]),
        "short-url:resolve",
    );
    assert!(resolved.contains("https://rust-lang.org"));

    // Missing resolve -> exit code 1
    let missing_resolve = run_cli(&bin, &db_str, &["short-url:resolve", "nope"], &[]);
    assert_eq!(missing_resolve.status.code(), Some(1));

    assert_ok(
        &run_cli(
            &bin,
            &db_str,
            &["short-url:edit", "rust", "-l", "https://www.rust-lang.org", "-t", "systems"],
            &[],
        ),
        "short-url:edit",
    );

    let rules_json = r#"[{"longUrl":"https://m.rust-lang.org","conditions":[{"type":"device","matchValue":"mobile"}]}]"#;
    let rules_out = assert_ok(
        &run_cli(&bin, &db_str, &["short-url:manage-rules", "rust", "--rules", rules_json], &[]),
        "short-url:manage-rules",
    );
    assert!(rules_out.contains("Rules properly saved"));

    let listed = assert_ok(
        &run_cli(&bin, &db_str, &["short-url:list", "--all", "--show-tags"], &[]),
        "short-url:list",
    );
    assert!(listed.contains("rust"));
    assert!(listed.contains("systems"));

    // Expired short URL + delete-expired
    assert_ok(
        &run_cli(
            &bin,
            &db_str,
            &[
                "short-url:create",
                "https://old.example",
                "-c",
                "expired1",
                "-u",
                "2020-01-01T00:00:00+00:00",
            ],
            &[],
        ),
        "short-url:create expired",
    );
    let del_exp = assert_ok(
        &run_cli(&bin, &db_str, &["short-url:delete-expired", "-f"], &[]),
        "short-url:delete-expired",
    );
    assert!(del_exp.contains('1'));

    // 5. short-url:import (CSV and Shlink JSON with visits + orphan visits)
    let csv_file = dir.path().join("import.csv");
    std::fs::write(
        &csv_file,
        "longUrl,shortCode,tags,title\nhttps://csv.example/1,csv1,\"imp,csv\",CSV Link\n",
    )
    .unwrap();
    assert_ok(
        &run_cli(
            &bin,
            &db_str,
            &[
                "short-url:import",
                "csv",
                "--file",
                csv_file.to_str().unwrap(),
                "--import-short-codes",
            ],
            &[],
        ),
        "short-url:import csv",
    );

    let shlink_json = dir.path().join("shlink_export.json");
    std::fs::write(
        &shlink_json,
        r#"{
          "shortUrls": [{
            "longUrl": "https://imported.example/sh",
            "shortCode": "imp1",
            "domain": "dom.cli.test",
            "tags": ["imported"],
            "visits": [{
              "referer": "https://ref.test",
              "userAgent": "Mozilla/5.0",
              "date": "2026-01-15T12:00:00+00:00"
            }]
          }],
          "orphanVisits": [{
            "referer": "",
            "userAgent": "Mozilla/5.0",
            "date": "2026-01-15T12:05:00+00:00",
            "visitedUrl": "https://dom.cli.test/missing",
            "type": "invalid_short_url"
          }]
        }"#,
    )
    .unwrap();
    assert_ok(
        &run_cli(
            &bin,
            &db_str,
            &[
                "short-url:import",
                "shlink",
                "--file",
                shlink_json.to_str().unwrap(),
                "--import-short-codes",
                "--import-visits",
                "--import-orphan-visits",
            ],
            &[],
        ),
        "short-url:import shlink",
    );

    // 6. tag:* and domain:* and visit:* commands
    let tags = assert_ok(&run_cli(&bin, &db_str, &["tag:list"], &[]), "tag:list");
    assert!(tags.contains("systems"));
    assert!(tags.contains("imported"));

    assert_ok(&run_cli(&bin, &db_str, &["tag:rename", "csv", "csv-renamed"], &[]), "tag:rename");
    let tag_visits = assert_ok(
        &run_cli(&bin, &db_str, &["tag:visits", "imported", "-f", "csv"], &[]),
        "tag:visits",
    );
    assert!(tag_visits.contains("valid_short_url"));
    assert_ok(&run_cli(&bin, &db_str, &["tag:delete", "-t", "csv-renamed"], &[]), "tag:delete");

    assert_ok(
        &run_cli(
            &bin,
            &db_str,
            &["domain:redirects", "dom.cli.test", "--base-url-redirect", "https://home.cli.test"],
            &[],
        ),
        "domain:redirects",
    );
    let doms = assert_ok(
        &run_cli(&bin, &db_str, &["domain:list", "--show-redirects"], &[]),
        "domain:list",
    );
    assert!(doms.contains("dom.cli.test"));
    assert!(doms.contains("https://home.cli.test"));

    let dom_visits = assert_ok(
        &run_cli(&bin, &db_str, &["domain:visits", "dom.cli.test", "-f", "csv"], &[]),
        "domain:visits",
    );
    assert!(dom_visits.contains("valid_short_url"));

    let su_visits = assert_ok(
        &run_cli(
            &bin,
            &db_str,
            &["short-url:visits", "imp1", "-d", "dom.cli.test", "-f", "csv"],
            &[],
        ),
        "short-url:visits",
    );
    assert!(su_visits.contains("https://ref.test"));

    let orphan_visits =
        assert_ok(&run_cli(&bin, &db_str, &["visit:orphan", "-f", "csv"], &[]), "visit:orphan");
    assert!(orphan_visits.contains("invalid_short_url"));

    let non_orphan = assert_ok(
        &run_cli(&bin, &db_str, &["visit:non-orphan", "-f", "paginated"], &[]),
        "visit:non-orphan",
    );
    assert!(non_orphan.contains("Page 1 of 1"));

    // visit:locate using our minimal .mmdb file
    assert_ok(
        &run_cli(&bin, &db_str, &["visit:locate"], &[("GEOLITE_DB_PATH", &mmdb_str)]),
        "visit:locate",
    );

    assert_ok(
        &run_cli(
            &bin,
            &db_str,
            &["short-url:visits-delete", "imp1", "-d", "dom.cli.test", "-f"],
            &[],
        ),
        "short-url:visits-delete",
    );
    assert_ok(&run_cli(&bin, &db_str, &["visit:orphan-delete", "-f"], &[]), "visit:orphan-delete");
    assert_ok(
        &run_cli(&bin, &db_str, &["short-url:delete", "rust", "-i"], &[]),
        "short-url:delete",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_shlink_rest_api_migration_preserves_flags_rules_domains_and_visits() {
    use chrono::{Duration, Utc};
    use shlink_core::{
        AppConfig, DbConfig, DbDriver, NotFoundRedirects, RedirectCondition, RedirectConditionType,
        SetShortUrlRedirectRule, ShortUrlCreation, ShortUrlIdentifier, ShortUrlMode, VisitType,
        Visitor,
    };
    use shlink_db::{DatabasePool, RecordVisitInput};
    use shlink_rest::{AppState, build_router};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    let src_cfg = Arc::new(
        AppConfig::from_env_with(|k| match k {
            "DB_DRIVER" => Some("sqlite".to_string()),
            "DB_NAME" => Some(":memory:".to_string()),
            "DEFAULT_DOMAIN" => Some("yli.test".to_string()),
            "IS_HTTPS_ENABLED" | "SKIP_INITIAL_GEOLITE_DOWNLOAD" => Some("true".to_string()),
            "AUTO_RESOLVE_TITLES" => Some("false".to_string()),
            _ => None,
        })
        .expect("src config"),
    );

    let src_db = DatabasePool::connect(&src_cfg.db).await.expect("connect src db");
    src_db.migrate(Some("live-migration-key")).await.expect("migrate src db");

    // Default domain redirect
    src_db
        .domains()
        .set_redirects(
            "yli.test",
            &NotFoundRedirects {
                base_url_redirect: Some("https://home.example/".to_string()),
                regular_404_redirect: None,
                invalid_short_url_redirect: None,
            },
            None,
        )
        .await
        .expect("set domain redirect");

    // Short URL with forward_query=false, crawlable=true, tags, and multi-condition redirect rule
    let su = src_db
        .short_urls()
        .create(
            &ShortUrlCreation {
                long_url: "https://target.example/default".to_string(),
                long_url_hash: shlink_core::long_url_hash("https://target.example/default"),
                custom_slug: Some("promo".to_string()),
                path_prefix: None,
                short_code_length: 5,
                tags: vec!["live".to_string()],
                valid_since: None,
                valid_until: None,
                max_visits: None,
                domain: None,
                author_api_key_id: None,
                title: Some("Promo".to_string()),
                title_was_auto_resolved: false,
                crawlable: true,
                forward_query: false,
                find_if_exists: false,
                mode: ShortUrlMode::Strict,
            },
            None,
        )
        .await
        .expect("create short url");

    src_db
        .redirect_rules()
        .set_rules(
            su.id,
            &[SetShortUrlRedirectRule {
                long_url: "https://target.example/vip".to_string(),
                conditions: vec![
                    RedirectCondition {
                        condition_type: RedirectConditionType::QueryParam,
                        match_key: Some("tier".to_string()),
                        match_value: Some("vip".to_string()),
                    },
                    RedirectCondition {
                        condition_type: RedirectConditionType::QueryParam,
                        match_key: Some("lang".to_string()),
                        match_value: Some("zh".to_string()),
                    },
                ],
            }],
        )
        .await
        .expect("set rules");

    let t1 = Utc::now() - Duration::hours(2);
    let t2 = Utc::now() - Duration::hours(1);
    src_db
        .visits()
        .record_visit(&RecordVisitInput {
            short_url_id: Some(su.id),
            visit_type: VisitType::ValidShortUrl,
            visitor: Visitor::from_params(
                "Mozilla/5.0",
                "https://ref.one/",
                Some("1.1.1.1"),
                "https://yli.test/promo",
                None,
                Some("https://target.example/default"),
            ),
            date: t1,
        })
        .await
        .expect("record v1");
    let mut bot_visitor = Visitor::from_params(
        "curl/8.0",
        "",
        Some("2.2.2.2"),
        "https://yli.test/promo",
        None,
        Some("https://target.example/vip"),
    );
    bot_visitor.potential_bot = true;
    src_db
        .visits()
        .record_visit(&RecordVisitInput {
            short_url_id: Some(su.id),
            visit_type: VisitType::ValidShortUrl,
            visitor: bot_visitor,
            date: t2,
        })
        .await
        .expect("record v2");
    src_db
        .visits()
        .record_visit(&RecordVisitInput {
            short_url_id: None,
            visit_type: VisitType::InvalidShortUrl,
            visitor: Visitor::from_params(
                "ScannerBot/1.0",
                "",
                Some("3.3.3.3"),
                "https://yli.test/.env",
                None,
                None,
            ),
            date: t1,
        })
        .await
        .expect("record orphan 1");
    src_db
        .visits()
        .record_visit(&RecordVisitInput {
            short_url_id: None,
            visit_type: VisitType::Regular404,
            visitor: Visitor::from_params(
                "Mozilla/5.0",
                "",
                Some("4.4.4.4"),
                "https://yli.test/wp-login.php",
                None,
                None,
            ),
            date: t2,
        })
        .await
        .expect("record orphan 2");

    // Serve live source API
    let state = AppState::new(src_cfg, src_db.clone());
    let app = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind src server");
    let addr = listener.local_addr().expect("local addr");
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Migrate into fresh destination SQLite file via real CLI binary
    let dir = TempDirGuard::new("shlink_live_migrate_e2e");
    let dst_db_path = dir.path().join("dst.sqlite");
    let dst_db_str = dst_db_path.to_string_lossy().to_string();
    let bin = resolve_shlink_rs_binary();
    let src_url = format!("http://{addr}");

    assert_ok(
        &run_cli(&bin, &dst_db_str, &["db:migrate"], &[("DEFAULT_DOMAIN", "yli.test")]),
        "dst db:migrate",
    );
    let import_out = assert_ok(
        &run_cli(
            &bin,
            &dst_db_str,
            &[
                "short-url:import",
                "shlink",
                "--url",
                &src_url,
                "--api-key",
                "live-migration-key",
                "--import-short-codes",
                "--import-visits",
                "--import-orphan-visits",
            ],
            &[("DEFAULT_DOMAIN", "yli.test"), ("IS_HTTPS_ENABLED", "true")],
        ),
        "live short-url:import",
    );
    assert!(
        import_out.contains(
            "1 short URL(s) imported, 0 skipped, 2 visit(s) imported, 2 orphan visit(s) imported"
        ),
        "unexpected import output: {import_out}"
    );

    // Verify full fidelity in destination SQLite
    let dst_pool = DatabasePool::connect(&DbConfig {
        driver: DbDriver::Sqlite,
        host: String::new(),
        port: None,
        user: String::new(),
        password: String::new(),
        name: dst_db_str.clone(),
        unix_socket: None,
        use_encryption: false,
        tls_ca: None,
    })
    .await
    .expect("connect dst db");

    let dom = dst_pool
        .domains()
        .find_by_authority("yli.test", None)
        .await
        .expect("find domain")
        .expect("domain exists");
    assert_eq!(dom.redirects.base_url_redirect.as_deref(), Some("https://home.example/"));

    let dst_su = dst_pool
        .short_urls()
        .find_one(&ShortUrlIdentifier::new("promo", None), None)
        .await
        .expect("find su")
        .expect("su exists");
    assert!(dst_su.crawlable);
    assert!(!dst_su.forward_query);
    assert_eq!(dst_su.tags, vec!["live"]);
    let rules = dst_pool.redirect_rules().list_rules(dst_su.id).await.expect("list rules");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].long_url, "https://target.example/vip");
    assert_eq!(rules[0].conditions.len(), 2);

    let visit_stats = dst_pool.visits().get_stats(None).await.expect("stats");
    assert_eq!(visit_stats.non_orphan_visits.total, 2);
    assert_eq!(visit_stats.non_orphan_visits.non_bots, 1);
    assert_eq!(visit_stats.non_orphan_visits.bots, 1);
    assert_eq!(visit_stats.orphan_visits.total, 2);

    // Check chronological order (newest first in list_orphan_visits)
    let (orphans, _) = dst_pool
        .visits()
        .list_orphan_visits(&shlink_core::ListOrphanVisitsParams::default(), "yli.test", None)
        .await
        .expect("list orphans");
    assert_eq!(orphans.len(), 2);
    assert_eq!(orphans[0].visited_url.as_deref(), Some("https://yli.test/wp-login.php"));
    assert_eq!(orphans[1].visited_url.as_deref(), Some("https://yli.test/.env"));

    src_db.redirect_rules().set_rules(su.id, &[]).await.unwrap();
    dst_pool
        .domains()
        .set_redirects(
            "yli.test",
            &NotFoundRedirects {
                base_url_redirect: Some("https://keep.example/".into()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    src_db
        .domains()
        .set_redirects(
            "yli.test",
            &NotFoundRedirects {
                base_url_redirect: Some("https://overwrite.example/".into()),
                regular_404_redirect: Some("https://fill.example/".into()),
                invalid_short_url_redirect: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_ok(
        &run_cli(
            &bin,
            &dst_db_str,
            &[
                "short-url:import",
                "shlink",
                "--url",
                &src_url,
                "--api-key",
                "live-migration-key",
                "--import-short-codes",
            ],
            &[("DEFAULT_DOMAIN", "yli.test")],
        ),
        "resync rules and domains",
    );
    assert_eq!(
        dst_pool.redirect_rules().list_rules(dst_su.id).await.unwrap(),
        Vec::<shlink_core::ShortUrlRedirectRule>::new()
    );
    let redirects =
        dst_pool.domains().find_by_authority("yli.test", None).await.unwrap().unwrap().redirects;
    assert_eq!(redirects.base_url_redirect.as_deref(), Some("https://keep.example/"));
    assert_eq!(redirects.regular_404_redirect.as_deref(), Some("https://fill.example/"));
    server_handle.abort();
    dst_pool.close().await;
}
