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
