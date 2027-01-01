use std::fs;
use std::path::PathBuf;

use chrono::{Duration, Utc};
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use shlink_cli::{
    Cli, Commands, ImportSourceArg, OrphanVisitTypeArg, VisitsFormat, execute_command_with_output,
    execute_with_pool, exit_code_for_error,
};
use shlink_core::config::{DbConfig, DbDriver, MatomoConfig};
use shlink_core::{AppConfig, ShortUrlIdentifier, VisitType, Visitor};
use shlink_db::{DatabasePool, RecordVisitInput};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}_{}", uuid_like()));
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

fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let tid = format!("{:?}", std::thread::current().id());
    format!("{nanos}_{}", tid.replace(|c: char| !c.is_ascii_alphanumeric(), ""))
}

fn test_config(db_path: String) -> AppConfig {
    let mut cfg =
        AppConfig::from_env_with(|key| (key == "IS_HTTPS_ENABLED").then(|| "false".to_owned()))
            .expect("default config");
    cfg.db = DbConfig {
        driver: DbDriver::Sqlite,
        host: String::new(),
        port: None,
        user: String::new(),
        password: String::new(),
        name: db_path,
        unix_socket: None,
        use_encryption: false,
        tls_ca: None,
    };
    cfg.url_shortener.auto_resolve_titles = false;
    cfg
}

async fn setup_memory_pool() -> (DatabasePool, AppConfig) {
    let cfg = test_config(":memory:".to_string());
    let pool = DatabasePool::connect(&cfg.db).await.expect("connect memory sqlite");
    pool.migrate(None).await.expect("migrate");
    (pool, cfg)
}

type CommandCheck = (&'static [&'static str], fn(&Commands) -> bool);

#[test]
#[allow(clippy::too_many_lines)]
fn parses_all_34_subcommands_and_help() {
    let cmd = Cli::command();
    let subcommands: Vec<String> =
        cmd.get_subcommands().map(|s| s.get_name().to_string()).collect();
    assert_eq!(subcommands.len(), 34, "expected 34 subcommands, got {subcommands:?}");

    let expected_names = [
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

    for name in expected_names {
        assert!(subcommands.contains(&name.to_string()), "missing subcommand {name}");
        let err = Cli::try_parse_from(["shlink-rs", name, "--help"])
            .expect_err("help should return DisplayHelp");
        assert_eq!(err.kind(), ErrorKind::DisplayHelp, "help failed for {name}");
    }

    // Default / serve detection
    let default_cli = Cli::try_parse_from(["shlink-rs"]).unwrap();
    assert!(default_cli.is_serve());
    let serve_cli = Cli::try_parse_from(["shlink-rs", "serve"]).unwrap();
    assert!(serve_cli.is_serve());

    // Sample arg parsing across all commands
    let cases: Vec<CommandCheck> = vec![
        (&["shlink-rs", "db:ping"], |c| matches!(c, Commands::DbPing)),
        (&["shlink-rs", "db:create"], |c| matches!(c, Commands::DbCreate)),
        (&["shlink-rs", "db:migrate"], |c| matches!(c, Commands::DbMigrate)),
        (
            &[
                "shlink-rs",
                "api-key:generate",
                "-m",
                "ci",
                "-e",
                "2030-01-01",
                "-a",
                "-d",
                "s.test",
                "-o",
            ],
            |c| {
                matches!(
                    c,
                    Commands::ApiKeyGenerate {
                        name: Some(n),
                        expiration_date: Some(_),
                        author_only: true,
                        domain_only: Some(d),
                        no_orphan_visits: true,
                        key: None,
                        key_hash: None,
                    } if n == "ci" && d == "s.test"
                )
            },
        ),
        (
            &["shlink-rs", "api-key:initial", "secret"],
            |c| matches!(c, Commands::ApiKeyInitial { api_key: Some(k) } if k == "secret"),
        ),
        (&["shlink-rs", "api-key:list", "-e"], |c| {
            matches!(c, Commands::ApiKeyList { enabled_only: true })
        }),
        (
            &["shlink-rs", "api-key:disable", "ci"],
            |c| matches!(c, Commands::ApiKeyDisable { name: Some(n) } if n == "ci"),
        ),
        (&["shlink-rs", "api-key:rename", "old", "new"], |c| {
            matches!(
                c,
                Commands::ApiKeyRename { old_name: Some(o), new_name: Some(n) }
                if o == "old" && n == "new"
            )
        }),
        (
            &["shlink-rs", "api-key:delete", "ci", "-f"],
            |c| matches!(c, Commands::ApiKeyDelete { name: Some(n), force: true } if n == "ci"),
        ),
        (
            &[
                "shlink-rs",
                "short-url:create",
                "https://example.com",
                "-t",
                "a",
                "-t",
                "b",
                "-s",
                "2026-01-01",
                "-u",
                "2030-01-01",
                "-m",
                "10",
                "--title",
                "Example",
                "-r",
                "-w",
                "-d",
                "s.test",
                "-c",
                "slug",
                "-l",
                "6",
                "-p",
                "go",
                "-f",
            ],
            |c| {
                matches!(
                    c,
                    Commands::ShortUrlCreate {
                        long_url: Some(_),
                        tags,
                        crawlable: true,
                        no_forward_query: true,
                        find_if_exists: true,
                        ..
                    } if tags.len() == 2
                )
            },
        ),
        (
            &["shlink-rs", "short-url:edit", "slug", "-d", "s.test", "-l", "https://new.example"],
            |c| matches!(c, Commands::ShortUrlEdit { short_code: Some(sc), .. } if sc == "slug"),
        ),
        (
            &["shlink-rs", "short-url:resolve", "slug", "-d", "s.test"],
            |c| matches!(c, Commands::ShortUrlResolve { short_code: Some(sc), .. } if sc == "slug"),
        ),
        (
            &[
                "shlink-rs",
                "short-url:list",
                "-p",
                "2",
                "--all",
                "--search-term",
                "rust",
                "--tags-all",
                "--exclude-tag",
                "x",
                "--exclude-tags-all",
                "--exclude-max-visits-reached",
                "--exclude-past-valid-until",
                "-o",
                "visits-DESC",
                "--api-key-name",
                "ci",
                "--show-tags",
                "--show-domain",
                "-k",
            ],
            |c| {
                matches!(
                    c,
                    Commands::ShortUrlList {
                        page: 2,
                        all: true,
                        tags_all: true,
                        exclude_tags_all: true,
                        exclude_max_visits_reached: true,
                        exclude_past_valid_until: true,
                        show_tags: true,
                        show_domain: true,
                        show_api_key: true,
                        ..
                    }
                )
            },
        ),
        (&["shlink-rs", "short-url:delete", "slug", "-i"], |c| {
            matches!(c, Commands::ShortUrlDelete { ignore_threshold: true, .. })
        }),
        (
            &["shlink-rs", "short-url:delete-expired", "--evaluate-max-visits", "-f", "--dry-run"],
            |c| {
                matches!(
                    c,
                    Commands::ShortUrlDeleteExpired {
                        evaluate_max_visits: true,
                        force: true,
                        dry_run: true
                    }
                )
            },
        ),
        (&["shlink-rs", "short-url:visits", "slug", "-f", "csv"], |c| {
            matches!(c, Commands::ShortUrlVisits { format: VisitsFormat::Csv, .. })
        }),
        (&["shlink-rs", "short-url:visits-delete", "slug", "-f"], |c| {
            matches!(c, Commands::ShortUrlVisitsDelete { force: true, .. })
        }),
        (&["shlink-rs", "short-url:manage-rules", "slug", "--rules", "[]"], |c| {
            matches!(c, Commands::ShortUrlManageRules { rules: Some(_), .. })
        }),
        (
            &[
                "shlink-rs",
                "short-url:import",
                "shlink",
                "--file",
                "a.json",
                "--import-short-codes",
                "--import-visits",
                "--import-orphan-visits",
            ],
            |c| {
                matches!(
                    c,
                    Commands::ShortUrlImport {
                        source: ImportSourceArg::Shlink,
                        import_short_codes: true,
                        import_visits: true,
                        import_orphan_visits: true,
                        ..
                    }
                )
            },
        ),
        (&["shlink-rs", "tag:list"], |c| matches!(c, Commands::TagList)),
        (&["shlink-rs", "tag:rename", "old", "new"], |c| {
            matches!(c, Commands::TagRename { old_name: Some(_), new_name: Some(_) })
        }),
        (
            &["shlink-rs", "tag:delete", "-t", "a", "--name", "b"],
            |c| matches!(c, Commands::TagDelete { names } if names == &["a", "b"]),
        ),
        (&["shlink-rs", "tag:visits", "rust", "-f", "paginated"], |c| {
            matches!(c, Commands::TagVisits { format: VisitsFormat::Paginated, .. })
        }),
        (&["shlink-rs", "domain:list", "-r"], |c| {
            matches!(c, Commands::DomainList { show_redirects: true })
        }),
        (
            &["shlink-rs", "domain:redirects", "s.test", "--base-url-redirect", "https://b.test"],
            |c| matches!(c, Commands::DomainRedirects { domain: Some(d), .. } if d == "s.test"),
        ),
        (
            &["shlink-rs", "domain:visits", "s.test"],
            |c| matches!(c, Commands::DomainVisits { domain: Some(d), .. } if d == "s.test"),
        ),
        (&["shlink-rs", "visit:orphan", "-t", "invalid_short_url"], |c| {
            matches!(
                c,
                Commands::VisitOrphan { visit_type: Some(OrphanVisitTypeArg::InvalidShortUrl), .. }
            )
        }),
        (
            &["shlink-rs", "visit:non-orphan", "-d", "DEFAULT"],
            |c| matches!(c, Commands::VisitNonOrphan { domain: Some(d), .. } if d == "DEFAULT"),
        ),
        (&["shlink-rs", "visit:orphan-delete", "-f"], |c| {
            matches!(c, Commands::VisitOrphanDelete { force: true })
        }),
        (&["shlink-rs", "visit:download-db"], |c| matches!(c, Commands::VisitDownloadDb)),
        (&["shlink-rs", "visit:locate", "-r", "-a", "-f"], |c| {
            matches!(c, Commands::VisitLocate { retry: true, all: true, force: true })
        }),
        (&["shlink-rs", "integration:matomo:send-visits", "-s", "2026-01-01", "-f"], |c| {
            matches!(c, Commands::IntegrationMatomoSendVisits { force: true, .. })
        }),
        (
            &["shlink-rs", "env-var:read", "PORT"],
            |c| matches!(c, Commands::EnvVarRead { env_var: Some(v) } if v == "PORT"),
        ),
    ];

    for (args, check) in cases {
        let parsed = Cli::try_parse_from(args).unwrap_or_else(|e| panic!("failed {args:?}: {e}"));
        assert!(!parsed.is_serve());
        let cmd_val = parsed.into_command();
        assert!(check(&cmd_val), "unexpected parsed variant for {args:?}");
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn db_lifecycle_and_api_keys_e2e_against_sqlite_file() {
    let dir = TempDirGuard::new("shlink_cli_db_e2e");
    let db_file = dir.path().join("nested").join("shlink.sqlite");
    let mut cfg = test_config(db_file.to_string_lossy().to_string());
    cfg.initial_api_key = Some("boot-secret-key".to_string());

    let mut out = Vec::new();
    execute_command_with_output(Commands::DbCreate, &cfg, &mut out).await.unwrap();
    assert!(db_file.exists());

    out.clear();
    execute_command_with_output(Commands::DbMigrate, &cfg, &mut out).await.unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("migrations applied"));

    out.clear();
    execute_command_with_output(Commands::DbPing, &cfg, &mut out).await.unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("OK: connected"));

    // api-key:initial is idempotent when initial key was already seeded
    out.clear();
    execute_command_with_output(
        Commands::ApiKeyInitial { api_key: Some("ignored".to_string()) },
        &cfg,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("skipped"));

    // api-key:generate with roles
    out.clear();
    execute_command_with_output(
        Commands::ApiKeyGenerate {
            name: Some("ci-key".to_string()),
            expiration_date: Some("2030-01-01".to_string()),
            author_only: true,
            domain_only: Some("links.test".to_string()),
            no_orphan_visits: true,
            key: None,
            key_hash: None,
        },
        &cfg,
        &mut out,
    )
    .await
    .unwrap();
    let gen_out = String::from_utf8(out.clone()).unwrap();
    assert!(gen_out.contains("Generated API key:"));
    assert!(gen_out.contains("AUTHORED_SHORT_URLS"));
    assert!(gen_out.contains("DOMAIN_SPECIFIC"));
    assert!(gen_out.contains("NO_ORPHAN_VISITS"));

    // Explicit plaintext --key and pre-hashed --key-hash
    out.clear();
    execute_command_with_output(
        Commands::ApiKeyGenerate {
            name: Some("explicit-key".to_string()),
            expiration_date: None,
            author_only: false,
            domain_only: None,
            no_orphan_visits: false,
            key: Some("my-custom-key-123".to_string()),
            key_hash: None,
        },
        &cfg,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("my-custom-key-123"));

    out.clear();
    let sample_hash = shlink_core::hash_api_key("imported-raw-secret");
    execute_command_with_output(
        Commands::ApiKeyGenerate {
            name: Some("hashed-key".to_string()),
            expiration_date: None,
            author_only: false,
            domain_only: None,
            no_orphan_visits: false,
            key: None,
            key_hash: Some(sample_hash.clone()),
        },
        &cfg,
        &mut out,
    )
    .await
    .unwrap();
    assert!(
        String::from_utf8(out.clone())
            .unwrap()
            .contains("Imported API key hash for \"hashed-key\"")
    );
    let verify_pool = DatabasePool::connect(&cfg.db).await.unwrap();
    assert!(verify_pool.api_keys().find_by_raw_key("my-custom-key-123").await.unwrap().is_some());
    assert!(verify_pool.api_keys().find_by_raw_key("imported-raw-secret").await.unwrap().is_some());

    // Cannot assign domain-only to default_domain -> exit code 2
    let err = execute_command_with_output(
        Commands::ApiKeyGenerate {
            name: Some("bad-dom".to_string()),
            expiration_date: None,
            author_only: false,
            domain_only: Some(cfg.default_domain.clone()),
            no_orphan_visits: false,
            key: None,
            key_hash: None,
        },
        &cfg,
        &mut out,
    )
    .await
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Rename, list, disable, delete
    execute_command_with_output(
        Commands::ApiKeyRename {
            old_name: Some("ci-key".to_string()),
            new_name: Some("ci-key-v2".to_string()),
        },
        &cfg,
        &mut out,
    )
    .await
    .unwrap();

    execute_command_with_output(
        Commands::ApiKeyDisable { name: Some("ci-key-v2".to_string()) },
        &cfg,
        &mut out,
    )
    .await
    .unwrap();

    out.clear();
    execute_command_with_output(Commands::ApiKeyList { enabled_only: true }, &cfg, &mut out)
        .await
        .unwrap();
    let list_enabled = String::from_utf8(out.clone()).unwrap();
    assert!(!list_enabled.contains("ci-key-v2"));

    out.clear();
    execute_command_with_output(Commands::ApiKeyList { enabled_only: false }, &cfg, &mut out)
        .await
        .unwrap();
    let list_all = String::from_utf8(out.clone()).unwrap();
    assert!(list_all.contains("ci-key-v2"));
    assert!(list_all.contains("---"));

    execute_command_with_output(
        Commands::ApiKeyDelete { name: Some("ci-key-v2".to_string()), force: true },
        &cfg,
        &mut out,
    )
    .await
    .unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn short_url_rules_tags_domains_and_visits_workflows() {
    let (pool, mut cfg) = setup_memory_pool().await;
    cfg.delete_short_urls.visits_threshold = 2;
    cfg.delete_short_urls.check_visits_threshold = true;
    let mut out = Vec::new();

    // 1. Create short URLs
    execute_with_pool(
        Commands::ShortUrlCreate {
            long_url: Some("https://rust-lang.org".to_string()),
            tags: vec!["Rust Lang".to_string(), "docs".to_string()],
            valid_since: None,
            valid_until: None,
            max_visits: Some(5),
            title: Some("Rust Language".to_string()),
            crawlable: true,
            no_forward_query: false,
            domain: None,
            custom_slug: Some("rust".to_string()),
            short_code_length: None,
            path_prefix: None,
            find_if_exists: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    let create_out = String::from_utf8(out.clone()).unwrap();
    assert!(create_out.contains("http://localhost:8080/rust"));

    // Create an expired short URL on a custom domain
    let past = (Utc::now() - Duration::hours(2)).to_rfc3339();
    execute_with_pool(
        Commands::ShortUrlCreate {
            long_url: Some("https://expired.example".to_string()),
            tags: vec!["old".to_string()],
            valid_since: None,
            valid_until: Some(past),
            max_visits: None,
            title: None,
            crawlable: false,
            no_forward_query: true,
            domain: Some("s.test".to_string()),
            custom_slug: Some("old".to_string()),
            short_code_length: None,
            path_prefix: None,
            find_if_exists: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();

    // 2. Resolve
    out.clear();
    execute_with_pool(
        Commands::ShortUrlResolve { short_code: Some("rust".to_string()), domain: None },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("https://rust-lang.org"));

    // 3. Edit
    execute_with_pool(
        Commands::ShortUrlEdit {
            short_code: Some("rust".to_string()),
            domain: None,
            long_url: Some("https://www.rust-lang.org".to_string()),
            tags: Some(vec!["rust".to_string(), "systems".to_string()]),
            clear_tags: false,
            valid_since: None,
            clear_valid_since: false,
            valid_until: None,
            clear_valid_until: false,
            max_visits: None,
            clear_max_visits: true,
            title: None,
            clear_title: true,
            crawlable: false,
            no_crawlable: false,
            no_forward_query: true,
            forward_query: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();

    let updated = pool
        .short_urls()
        .find_one(&ShortUrlIdentifier::new("rust", None), None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.original_url, "https://www.rust-lang.org");
    assert_eq!(updated.title, None);
    assert_eq!(updated.max_visits, None);
    assert!(!updated.forward_query);
    assert_eq!(updated.tags, vec!["rust", "systems"]);

    // 4. Manage redirect rules (--rules JSON, list, --clear)
    let rules_json = r#"[{"longUrl":"https://mobile.rust-lang.org","conditions":[{"type":"device","matchValue":"mobile"}]}]"#;
    out.clear();
    execute_with_pool(
        Commands::ShortUrlManageRules {
            short_code: Some("rust".to_string()),
            domain: None,
            rules: Some(rules_json.to_string()),
            clear: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("Rules properly saved"));
    assert_eq!(pool.redirect_rules().list_rules(updated.id).await.unwrap().len(), 1);

    // Invalid rules JSON returns exit code 2
    let bad_rules = execute_with_pool(
        Commands::ShortUrlManageRules {
            short_code: Some("rust".to_string()),
            domain: None,
            rules: Some(r#"[{"longUrl":"not-a-url","conditions":[]}]"#.to_string()),
            clear: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap_err();
    assert_eq!(bad_rules.exit_code(), 2);

    // List rules non-interactively
    out.clear();
    execute_with_pool(
        Commands::ShortUrlManageRules {
            short_code: Some("rust".to_string()),
            domain: None,
            rules: None,
            clear: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("https://mobile.rust-lang.org"));

    // Clear rules
    execute_with_pool(
        Commands::ShortUrlManageRules {
            short_code: Some("rust".to_string()),
            domain: None,
            rules: None,
            clear: true,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert_eq!(pool.redirect_rules().list_rules(updated.id).await.unwrap().len(), 0);

    // 5. Record 2 visits + 1 orphan visit
    for i in 0..2 {
        pool.visits()
            .record_visit(&RecordVisitInput {
                short_url_id: Some(updated.id),
                visit_type: VisitType::ValidShortUrl,
                visitor: Visitor::from_params(
                    "Mozilla/5.0",
                    "https://ref.test",
                    Some("127.0.0.1"),
                    "http://localhost:8080/rust",
                    None,
                    Some("https://www.rust-lang.org"),
                ),
                date: Utc::now() - Duration::minutes(i + 1),
            })
            .await
            .unwrap();
    }
    pool.visits()
        .record_visit(&RecordVisitInput {
            short_url_id: None,
            visit_type: VisitType::InvalidShortUrl,
            visitor: Visitor::from_params(
                "curl/8.0",
                "",
                Some("1.2.3.4"),
                "http://localhost:8080/nope",
                None,
                None,
            ),
            date: Utc::now(),
        })
        .await
        .unwrap();

    // 6. List short URLs
    out.clear();
    execute_with_pool(
        Commands::ShortUrlList {
            page: 1,
            all: true,
            start_date: None,
            end_date: None,
            search_term: Some("RUST".to_string()),
            domain: None,
            tags: vec!["rust".to_string()],
            tags_all: false,
            exclude_tags: vec![],
            exclude_tags_all: false,
            exclude_max_visits_reached: false,
            exclude_past_valid_until: false,
            order_by: Some("visits-DESC".to_string()),
            api_key_name: None,
            show_tags: true,
            show_domain: true,
            show_api_key: true,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    let list_out = String::from_utf8(out.clone()).unwrap();
    assert!(list_out.contains("rust"));
    assert!(list_out.contains("systems"));
    assert!(list_out.contains("DEFAULT"));

    // 7. Visits commands (table + CSV)
    out.clear();
    execute_with_pool(
        Commands::ShortUrlVisits {
            short_code: Some("rust".to_string()),
            domain: None,
            start_date: None,
            end_date: None,
            format: VisitsFormat::Csv,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    let csv_out = String::from_utf8(out.clone()).unwrap();
    assert!(csv_out.starts_with(
        "Date,Potential bot,User agent,Referer,Country,Region,City,Visited URL,Redirect URL,Type\n"
    ));
    assert!(csv_out.contains("https://www.rust-lang.org"));

    out.clear();
    execute_with_pool(
        Commands::VisitOrphan {
            domain: None,
            visit_type: Some(OrphanVisitTypeArg::InvalidShortUrl),
            start_date: None,
            end_date: None,
            format: VisitsFormat::Csv,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("invalid_short_url"));

    out.clear();
    execute_with_pool(
        Commands::VisitNonOrphan {
            domain: Some("DEFAULT".to_string()),
            start_date: None,
            end_date: None,
            format: VisitsFormat::Paginated,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("Page 1 of 1"));

    // 8. Tags workflow
    out.clear();
    execute_with_pool(Commands::TagList, &cfg, &pool, &mut out).await.unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("systems"));

    execute_with_pool(
        Commands::TagRename {
            old_name: Some("systems".to_string()),
            new_name: Some("systems-prog".to_string()),
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();

    out.clear();
    execute_with_pool(
        Commands::TagVisits {
            tag: Some("systems-prog".to_string()),
            domain: None,
            start_date: None,
            end_date: None,
            format: VisitsFormat::Full,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("https://ref.test"));

    execute_with_pool(
        Commands::TagDelete { names: vec!["systems-prog".to_string()] },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();

    // 9. Domains workflow
    execute_with_pool(
        Commands::DomainRedirects {
            domain: Some("s.test".to_string()),
            base_url_redirect: Some("https://home.s.test".to_string()),
            regular_404_redirect: Some("https://404.s.test".to_string()),
            invalid_short_url_redirect: None,
            clear_base_url_redirect: false,
            clear_regular_404_redirect: false,
            clear_invalid_short_url_redirect: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();

    out.clear();
    execute_with_pool(Commands::DomainList { show_redirects: true }, &cfg, &pool, &mut out)
        .await
        .unwrap();
    let dom_out = String::from_utf8(out.clone()).unwrap();
    assert!(dom_out.contains("s.test"));
    assert!(dom_out.contains("https://home.s.test"));

    out.clear();
    execute_with_pool(
        Commands::DomainVisits {
            domain: Some("DEFAULT".to_string()),
            start_date: None,
            end_date: None,
            format: VisitsFormat::Full,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("http://localhost:8080/rust"));

    // 10. Threshold check on short-url:delete, dry-run & delete-expired, visit deletions
    let thresh_err = execute_with_pool(
        Commands::ShortUrlDelete {
            short_code: Some("rust".to_string()),
            domain: None,
            ignore_threshold: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap_err();
    assert_eq!(thresh_err.exit_code(), 1);

    out.clear();
    execute_with_pool(
        Commands::ShortUrlDeleteExpired { evaluate_max_visits: false, force: true, dry_run: true },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out.clone()).unwrap().contains("There are 1 expired short URLs"));

    execute_with_pool(
        Commands::ShortUrlDeleteExpired { evaluate_max_visits: false, force: true, dry_run: false },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();

    execute_with_pool(
        Commands::ShortUrlVisitsDelete {
            short_code: Some("rust".to_string()),
            domain: None,
            force: true,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();

    execute_with_pool(Commands::VisitOrphanDelete { force: true }, &cfg, &pool, &mut out)
        .await
        .unwrap();

    execute_with_pool(
        Commands::ShortUrlDelete {
            short_code: Some("rust".to_string()),
            domain: None,
            ignore_threshold: true,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn import_shlink_csv_bitly_yourls_and_remote_url_are_idempotent() {
    let dir = TempDirGuard::new("shlink_cli_import");
    let (pool, cfg) = setup_memory_pool().await;
    let mut out = Vec::new();

    // 1. Shlink JSON import with rules, visits, and orphan visits
    let shlink_json_path = dir.path().join("shlink.json");
    let shlink_json = r#"{
        "shortUrls": [
            {
                "longUrl": "https://shlink.io",
                "shortCode": "sh1",
                "dateCreated": "2026-01-01T00:00:00+00:00",
                "tags": ["shlink"],
                "redirectRules": [
                    {
                        "longUrl": "https://shlink.io/ios",
                        "conditions": [{"type": "device", "matchValue": "ios"}]
                    }
                ],
                "visits": [
                    {
                        "referer": "https://google.com",
                        "userAgent": "Mozilla/5.0",
                        "date": "2026-01-02T00:00:00+00:00"
                    }
                ]
            }
        ],
        "orphanVisits": [
            {
                "referer": "",
                "userAgent": "curl/8.0",
                "date": "2026-01-03T00:00:00+00:00",
                "visitedUrl": "http://localhost:8080/missing",
                "type": "invalid_short_url"
            }
        ]
    }"#;
    fs::write(&shlink_json_path, shlink_json).unwrap();

    execute_with_pool(
        Commands::ShortUrlImport {
            source: ImportSourceArg::Shlink,
            file: Some(shlink_json_path.to_string_lossy().to_string()),
            url: None,
            token: None,
            api_key: None,
            import_short_codes: true,
            import_visits: true,
            import_orphan_visits: true,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    let first_out = String::from_utf8(out.clone()).unwrap();
    assert!(first_out.contains(
        "1 short URL(s) imported, 0 skipped, 1 visit(s) imported, 1 orphan visit(s) imported"
    ));

    // Re-importing same file is idempotent (0 new URLs, 1 skipped, 0 duplicate visits)
    out.clear();
    execute_with_pool(
        Commands::ShortUrlImport {
            source: ImportSourceArg::Shlink,
            file: Some(shlink_json_path.to_string_lossy().to_string()),
            url: None,
            token: None,
            api_key: None,
            import_short_codes: true,
            import_visits: true,
            import_orphan_visits: true,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    let second_out = String::from_utf8(out.clone()).unwrap();
    assert!(second_out.contains(
        "0 short URL(s) imported, 1 skipped, 0 visit(s) imported, 0 orphan visit(s) imported"
    ));

    let link = pool
        .short_urls()
        .find_one(&ShortUrlIdentifier::new("sh1", None), None)
        .await
        .unwrap()
        .unwrap();
    let mut export: serde_json::Value = serde_json::from_str(shlink_json).unwrap();
    for target in [Some("https://changed.example/"), None, Some("https://added.example/")] {
        export["shortUrls"][0]["redirectRules"]=target.map_or_else(||serde_json::json!([]),|url|serde_json::json!([{"longUrl":url,"conditions":[{"type":"device","matchValue":"ios"}]}]));
        fs::write(&shlink_json_path, export.to_string()).unwrap();
        let cmd = Cli::try_parse_from([
            "shlink-rs",
            "short-url:import",
            "shlink",
            "--file",
            shlink_json_path.to_str().unwrap(),
            "--import-short-codes",
        ])
        .unwrap()
        .into_command();
        execute_with_pool(cmd, &cfg, &pool, &mut out).await.unwrap();
        let rules = pool.redirect_rules().list_rules(link.id).await.unwrap();
        assert_eq!(rules.first().map(|r| r.long_url.as_str()), target);
    }

    // 2. CSV import
    let csv_path = dir.path().join("urls.csv");
    fs::write(&csv_path, "longUrl,shortCode,tags\nhttps://example.org/csv,csv1,\"a,b\"\n").unwrap();
    execute_with_pool(
        Commands::ShortUrlImport {
            source: ImportSourceArg::Csv,
            file: Some(csv_path.to_string_lossy().to_string()),
            url: None,
            token: None,
            api_key: None,
            import_short_codes: true,
            import_visits: false,
            import_orphan_visits: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(
        pool.short_urls()
            .find_one(&ShortUrlIdentifier::new("csv1", None), None)
            .await
            .unwrap()
            .is_some()
    );

    // 3. Bitly JSON via --url + --token mock HTTP server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let bitly_body = r#"{"links":[{"id":"bit.ly/b1","long_url":"https://bitly.example","created_at":"2026-02-01T00:00:00+0000","tags":["promo"]}]}"#;
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0_u8; 2048];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let status = if req.contains("Authorization: Bearer tok123")
                || req.contains("authorization: Bearer tok123")
            {
                "200 OK"
            } else {
                "401 Unauthorized"
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bitly_body}",
                bitly_body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    execute_with_pool(
        Commands::ShortUrlImport {
            source: ImportSourceArg::Bitly,
            file: None,
            url: Some(format!("http://{addr}/bitly.json")),
            token: Some("tok123".to_string()),
            api_key: None,
            import_short_codes: true,
            import_visits: false,
            import_orphan_visits: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(
        pool.short_urls()
            .find_one(&ShortUrlIdentifier::new("b1", None), None)
            .await
            .unwrap()
            .is_some()
    );

    // 4. Yourls JSON
    let yourls_path = dir.path().join("yourls.json");
    fs::write(
        &yourls_path,
        r#"[{"keyword":"y1","url":"https://yourls.example","title":"Yourls Link"}]"#,
    )
    .unwrap();
    execute_with_pool(
        Commands::ShortUrlImport {
            source: ImportSourceArg::Yourls,
            file: Some(yourls_path.to_string_lossy().to_string()),
            url: None,
            token: None,
            api_key: None,
            import_short_codes: true,
            import_visits: false,
            import_orphan_visits: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(
        pool.short_urls()
            .find_one(&ShortUrlIdentifier::new("y1", None), None)
            .await
            .unwrap()
            .is_some()
    );

    // 5. import_short_codes = false generates a fresh random short code instead of reusing source code
    let no_code_csv = dir.path().join("nocode.csv");
    fs::write(&no_code_csv, "longUrl,shortCode\nhttps://random-slug.example,do_not_reuse\n")
        .unwrap();
    for _ in 0..2 {
        execute_with_pool(
            Commands::ShortUrlImport {
                source: ImportSourceArg::Csv,
                file: Some(no_code_csv.to_string_lossy().to_string()),
                url: None,
                token: None,
                api_key: None,
                import_short_codes: false,
                import_visits: false,
                import_orphan_visits: false,
            },
            &cfg,
            &pool,
            &mut out,
        )
        .await
        .unwrap();
    }
    assert!(
        pool.short_urls()
            .find_one(&ShortUrlIdentifier::new("do_not_reuse", None), None)
            .await
            .unwrap()
            .is_none()
    );
    let (listed, _) = pool
        .short_urls()
        .list(
            &shlink_core::ListShortUrlsParams {
                search_term: Some("random-slug.example".to_string()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_ne!(listed[0].short_code, "do_not_reuse");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn matomo_geolite_and_env_var_commands() {
    let dir = TempDirGuard::new("shlink_cli_misc");
    let (pool, mut cfg) = setup_memory_pool().await;
    cfg.geolite.db_path = dir.path().join("missing.mmdb").to_string_lossy().to_string();
    let mut out = Vec::new();

    // 1. env-var:read
    execute_command_with_output(
        Commands::EnvVarRead { env_var: Some("DEFAULT_SHORT_CODES_LENGTH".to_string()) },
        &cfg,
        &mut out,
    )
    .await
    .unwrap();
    assert_eq!(String::from_utf8(out.clone()).unwrap().trim(), "5");

    let bad_env = execute_command_with_output(
        Commands::EnvVarRead { env_var: Some("NON_EXISTENT_SHLINK_VAR".to_string()) },
        &cfg,
        &mut out,
    )
    .await
    .unwrap_err();
    assert_eq!(bad_env.exit_code(), 2);
    assert_eq!(exit_code_for_error(&anyhow::Error::new(bad_env)), 2);

    // 2. visit:download-db fails with clear runtime error when license key missing
    let dl_err =
        execute_with_pool(Commands::VisitDownloadDb, &cfg, &pool, &mut out).await.unwrap_err();
    assert_eq!(dl_err.exit_code(), 1);

    // 3. integration:matomo:send-visits fails when disabled, succeeds against mock server when enabled
    let matomo_disabled = execute_with_pool(
        Commands::IntegrationMatomoSendVisits { since: None, until: None, force: true },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap_err();
    assert_eq!(matomo_disabled.exit_code(), 1);

    // Record a short URL with title + visit, and send to mock Matomo server
    execute_with_pool(
        Commands::ShortUrlCreate {
            long_url: Some("https://matomo-target.example".to_string()),
            tags: vec![],
            valid_since: None,
            valid_until: None,
            max_visits: None,
            title: Some("My Matomo Title".to_string()),
            crawlable: false,
            no_forward_query: false,
            domain: None,
            custom_slug: Some("matomo1".to_string()),
            short_code_length: None,
            path_prefix: None,
            find_if_exists: false,
        },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    let su = pool
        .short_urls()
        .find_one(&ShortUrlIdentifier::new("matomo1", None), None)
        .await
        .unwrap()
        .unwrap();
    pool.visits()
        .record_visit(&RecordVisitInput {
            short_url_id: Some(su.id),
            visit_type: VisitType::ValidShortUrl,
            visitor: Visitor::from_params(
                "Mozilla/5.0",
                "",
                Some("1.2.3.4"),
                "http://localhost:8080/matomo1",
                None,
                Some("https://matomo-target.example"),
            ),
            date: Utc::now(),
        })
        .await
        .unwrap();

    let captured_body = std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
    let captured_clone = std::sync::Arc::clone(&captured_body);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0_u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            *captured_clone.lock().await = String::from_utf8_lossy(&buf[..n]).into_owned();
            let _ = stream
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        }
    });

    cfg.matomo = MatomoConfig {
        enabled: true,
        base_url: Some(format!("http://{addr}")),
        site_id: Some("1".to_string()),
        api_token: Some("tok".to_string()),
        visit_type_dimension_id: None,
        is_orphan_dimension_id: None,
        visit_domain_dimension_id: None,
    };

    out.clear();
    execute_with_pool(
        Commands::IntegrationMatomoSendVisits { since: None, until: None, force: true },
        &cfg,
        &pool,
        &mut out,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(out).unwrap().contains("1 visits sent to Matomo."));
    let req_text = captured_body.lock().await.clone();
    assert!(req_text.contains("action_name=My+Matomo+Title"));
}

#[tokio::test]
async fn list_shortcuts_local_dates_and_zero_visit_limit() {
    let cmd = Cli::try_parse_compatible(
        ["shlink-rs", "short-url:list", "-kn", "key", "-et", "test", "-st", "abc"].map(Into::into),
    )
    .unwrap()
    .into_command();
    assert!(
        matches!(cmd,Commands::ShortUrlList{api_key_name:Some(k),exclude_tags,search_term:Some(q),..} if k=="key" && exclude_tags==["test"] && q=="abc")
    );
    let (pool, mut cfg) = setup_memory_pool().await;
    cfg.server.timezone = "Asia/Shanghai".parse().unwrap();
    for args in [
        vec![
            "short-url:create",
            "https://example.com",
            "-c",
            "paused",
            "-s",
            "2027-01-01",
            "-m",
            "0",
        ],
        vec!["short-url:edit", "paused", "-u", "2027-01-02", "-m", "0"],
    ] {
        let cmd =
            Cli::try_parse_from(std::iter::once("shlink-rs").chain(args)).unwrap().into_command();
        execute_with_pool(cmd, &cfg, &pool, &mut Vec::new()).await.unwrap();
        let entity = pool
            .short_urls()
            .find_one(&ShortUrlIdentifier::new("paused", None), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entity.max_visits, Some(0));
        assert_eq!(entity.valid_since.unwrap().to_rfc3339(), "2026-12-31T16:00:00+00:00");
    }
    assert!(
        Cli::try_parse_from(["shlink-rs", "short-url:edit", "paused", "-m", "2147483648"]).is_err()
    );
}
