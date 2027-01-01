use chrono::{Duration, Utc};
use shlink_core::config::{DbConfig, DbDriver, DeleteShortUrlsConfig, UrlShortenerConfig};
use shlink_core::{
    ALL_ITEMS_PER_PAGE, ApiKeyMeta, CoreError, DEFAULT_AUTHORITY, DateRange,
    GeolocationDbUpdateStatus, ImportSource, ImportedRedirectRule, ImportedShortUrl,
    ImportedShortUrlMeta, ListOrphanVisitsParams, ListShortUrlsParams, ListTagsParams,
    ListVisitsParams, NotFoundRedirects, OrderDirection, Ordering, OrphanVisitType,
    RedirectCondition, RedirectConditionType, RoleDefinition, SetShortUrlRedirectRule,
    ShortUrlCreation, ShortUrlCreationInput, ShortUrlEdition, ShortUrlIdentifier, ShortUrlMode,
    ShortUrlOrderableField, TagOrderableField, TagsMode, TriState, VisitLocationDto, VisitType,
    Visitor, validate_short_url_creation,
};
use shlink_db::{DatabasePool, DbError, RecordVisitInput};

async fn setup_sqlite_db(initial_api_key: Option<&str>) -> DatabasePool {
    let cfg = DbConfig {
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
    let pool = DatabasePool::connect(&cfg).await.expect("connect sqlite");
    pool.migrate(initial_api_key).await.expect("migrate sqlite");
    pool
}

fn make_creation(
    long_url: &str,
    custom_slug: Option<&str>,
    domain: Option<&str>,
    tags: &[&str],
    mode: ShortUrlMode,
) -> ShortUrlCreation {
    let cfg = UrlShortenerConfig { mode, ..UrlShortenerConfig::default() };
    validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: long_url.to_string(),
            custom_slug: custom_slug.map(str::to_string),
            domain: domain.map(str::to_string),
            tags: tags.iter().map(|s| (*s).to_string()).collect(),
            forward_query: true,
            ..ShortUrlCreationInput::default()
        },
        &cfg,
    )
    .expect("valid creation")
}

#[tokio::test]
async fn migrations_are_idempotent_and_seed_initial_api_key() {
    let pool = setup_sqlite_db(Some("seed-secret-key")).await;

    // Second migration run is idempotent and does not duplicate initial key
    pool.migrate(Some("another-ignored-key")).await.expect("second migrate");

    let keys = pool.api_keys().list(false).await.expect("list keys");
    assert_eq!(keys.len(), 1);
    assert!(
        pool.api_keys().find_by_raw_key("seed-secret-key").await.expect("find seeded").is_some()
    );
    assert!(
        pool.api_keys()
            .find_by_raw_key("another-ignored-key")
            .await
            .expect("find ignored")
            .is_none()
    );

    // Verify all 14 Shlink tables + _shlink_migrations exist
    let DatabasePool::Sqlite(ref sqlite) = pool else {
        panic!("expected sqlite pool");
    };
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(sqlite)
    .await
    .expect("query sqlite_master");

    for expected in [
        "_shlink_migrations",
        "api_key_roles",
        "api_keys",
        "domains",
        "geolocation_db_updates",
        "orphan_visits_counts",
        "redirect_conditions",
        "redirect_conditions_in_short_url_redirect_rules",
        "short_url_redirect_rules",
        "short_url_visits_counts",
        "short_urls",
        "short_urls_in_tags",
        "tags",
        "visit_locations",
        "visits",
    ] {
        assert!(tables.iter().any(|t| t == expected), "missing table {expected} in {tables:?}");
    }

    let versions: Vec<String> =
        sqlx::query_scalar("SELECT version FROM _shlink_migrations ORDER BY version")
            .fetch_all(sqlite)
            .await
            .expect("query _shlink_migrations");
    assert_eq!(
        versions,
        vec![
            "0001_initial_schema".to_string(),
            "0002_mssql_nvarchar_max".to_string(),
            "0003_import_visits".to_string(),
            "0004_visits_indexes".to_string(),
        ]
    );
}

#[tokio::test]
async fn api_key_repo_crud_roles_and_conflicts() {
    let pool = setup_sqlite_db(None).await;
    let repo = pool.api_keys();

    let created_initial = repo.create_initial("first-key").await.expect("create initial");
    assert!(created_initial.is_some());
    assert!(repo.create_initial("second-key").await.expect("create initial noop").is_none());

    let dom = pool.domains().get_or_create("s.test").await.expect("get_or_create domain");

    let meta = ApiKeyMeta::from_params(
        Some("raw-domain-key".to_string()),
        Some("ci-key".to_string()),
        Some(Utc::now() + Duration::days(1)),
        vec![RoleDefinition::domain_specific(dom.id, "s.test"), RoleDefinition::no_orphan_visits()],
    );
    let ci_key = repo.create(&meta).await.expect("create api key");
    assert_eq!(ci_key.name.as_deref(), Some("ci-key"));
    assert_eq!(ci_key.roles.len(), 2);
    assert!(ci_key.forbids_orphan_visits());
    assert_eq!(ci_key.domain_role_scope(), Some((Some(dom.id), Some("s.test"))));

    // Duplicate name fails with ApiKeyConflict
    let dup_meta = ApiKeyMeta::from_params(
        Some("other-raw".to_string()),
        Some("ci-key".to_string()),
        None,
        vec![],
    );
    let err = repo.create(&dup_meta).await.expect_err("duplicate name");
    assert!(matches!(err, DbError::Core(CoreError::ApiKeyConflict(_))));

    // Expired key excluded when enabled_only = true
    let expired_meta = ApiKeyMeta::from_params(
        Some("expired-raw".to_string()),
        Some("old-key".to_string()),
        Some(Utc::now() - Duration::hours(1)),
        vec![],
    );
    repo.create(&expired_meta).await.expect("create expired");
    assert_eq!(repo.list(false).await.expect("all").len(), 3);
    assert_eq!(repo.list(true).await.expect("enabled only").len(), 2);

    // Rename & conflict
    let renamed = repo.rename("ci-key", "ci-key-v2").await.expect("rename");
    assert_eq!(renamed.name.as_deref(), Some("ci-key-v2"));

    let conflict = repo.rename("ci-key-v2", "old-key").await.expect_err("rename conflict");
    assert!(matches!(conflict, DbError::Core(CoreError::ApiKeyConflict(_))));

    // Disable & delete
    let disabled = repo.disable_by_name("ci-key-v2").await.expect("disable");
    assert!(!disabled.enabled);
    assert_eq!(repo.list(true).await.expect("enabled after disable").len(), 1);

    repo.delete_by_name("ci-key-v2").await.expect("delete");
    assert!(repo.find_by_name("ci-key-v2").await.expect("find deleted").is_none());
    assert!(matches!(
        repo.delete_by_name("missing").await.unwrap_err(),
        DbError::Core(CoreError::ApiKeyNotFound(_))
    ));
}

#[tokio::test]
async fn short_url_strict_loose_domain_fallback_and_find_if_exists() {
    let pool = setup_sqlite_db(None).await;
    let su_repo = pool.short_urls();

    // Default domain short URL with mixed-case code "AbC"
    let default_su = su_repo
        .create(
            &make_creation(
                "https://default.example/1",
                Some("AbC"),
                None,
                &["Rust Lang", "web"],
                ShortUrlMode::Strict,
            ),
            None,
        )
        .await
        .expect("create default short url");
    assert_eq!(default_su.short_code, "AbC");
    assert_eq!(default_su.tags, vec!["rust-lang", "web"]);

    // Default-domain uniqueness enforced even when domain_id IS NULL
    let dup_err = su_repo
        .create(
            &make_creation(
                "https://duplicate.example",
                Some("AbC"),
                None,
                &[],
                ShortUrlMode::Strict,
            ),
            None,
        )
        .await
        .expect_err("default domain duplicate slug");
    assert!(matches!(
        dup_err,
        DbError::Core(CoreError::NonUniqueSlug { ref slug, domain: None }) if slug == "AbC"
    ));

    // Same slug allowed on a custom domain
    let domain_su = su_repo
        .create(
            &make_creation(
                "https://custom-dom.example/1",
                Some("AbC"),
                Some("s.test"),
                &[],
                ShortUrlMode::Strict,
            ),
            None,
        )
        .await
        .expect("create domain short url");
    assert_eq!(domain_su.domain.as_deref(), Some("s.test"));

    // Domain fallback:
    // 1. s.test -> prefers domain-specific row
    let resolved_s = su_repo
        .find_one_with_domain_fallback(
            &ShortUrlIdentifier::new("AbC", Some("s.test".to_string())),
            ShortUrlMode::Strict,
        )
        .await
        .expect("query")
        .expect("found");
    assert_eq!(resolved_s.id, domain_su.id);

    // 2. other.test -> falls back to default domain row
    let resolved_fallback = su_repo
        .find_one_with_domain_fallback(
            &ShortUrlIdentifier::new("AbC", Some("other.test".to_string())),
            ShortUrlMode::Strict,
        )
        .await
        .expect("query")
        .expect("found");
    assert_eq!(resolved_fallback.id, default_su.id);

    // 3. Strict mode is case-sensitive, Loose mode is case-insensitive
    assert!(
        su_repo
            .find_one_with_domain_fallback(
                &ShortUrlIdentifier::new("abc", None),
                ShortUrlMode::Strict,
            )
            .await
            .expect("query")
            .is_none()
    );
    let resolved_loose = su_repo
        .find_one_with_domain_fallback(&ShortUrlIdentifier::new("abc", None), ShortUrlMode::Loose)
        .await
        .expect("query")
        .expect("found loose");
    assert_eq!(resolved_loose.id, default_su.id);

    // find_if_exists returns existing when matching URL + tags
    let mut matching_creation = make_creation(
        "https://default.example/1",
        None,
        None,
        &["web", "rust lang"],
        ShortUrlMode::Strict,
    );
    matching_creation.find_if_exists = true;
    let reused = su_repo.create(&matching_creation, None).await.expect("find_if_exists reuse");
    assert_eq!(reused.id, default_su.id);

    // Different tags creates a new short URL even with find_if_exists = true
    let mut diff_tags =
        make_creation("https://default.example/1", None, None, &["web"], ShortUrlMode::Strict);
    diff_tags.find_if_exists = true;
    let created_new = su_repo.create(&diff_tags, None).await.expect("different tags creates new");
    assert_ne!(created_new.id, default_su.id);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn short_url_update_tristate_threshold_delete_expired_and_list_filters() {
    let pool = setup_sqlite_db(None).await;
    let su_repo = pool.short_urls();
    let visit_repo = pool.visits();

    // Create author API keys to test role scoping and apiKeyName filtering
    let author_key = pool
        .api_keys()
        .create(&ApiKeyMeta::from_params(
            Some("author-raw".to_string()),
            Some("author-key".to_string()),
            None,
            vec![RoleDefinition::authored_short_urls()],
        ))
        .await
        .expect("create author key");

    let dom = pool.domains().get_or_create("dom.test").await.expect("create dom.test");
    let dom_key = pool
        .api_keys()
        .create(&ApiKeyMeta::from_params(
            Some("dom-raw".to_string()),
            Some("dom-key".to_string()),
            None,
            vec![RoleDefinition::domain_specific(dom.id, "dom.test")],
        ))
        .await
        .expect("create dom key");

    // Short URL 1: authored by author_key, tags [alpha, beta], crawlable, title "Rust Guide"
    let cfg = UrlShortenerConfig::default();
    let c1 = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://rust-lang.org/guide".to_string(),
            custom_slug: Some("guide".to_string()),
            tags: vec!["alpha".to_string(), "beta".to_string()],
            title: Some("Rust Guide".to_string()),
            crawlable: true,
            forward_query: true,
            max_visits: Some(2),
            valid_until: Some(Utc::now() + Duration::days(2)),
            author_api_key_id: Some(author_key.id),
            ..ShortUrlCreationInput::default()
        },
        &cfg,
    )
    .unwrap();
    let su1 = su_repo.create(&c1, None).await.expect("create su1");

    // Short URL 2: on dom.test, tags [beta, gamma], expired valid_until
    let c2 = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://example.org/expired".to_string(),
            custom_slug: Some("old-link".to_string()),
            domain: Some("dom.test".to_string()),
            tags: vec!["beta".to_string(), "gamma".to_string()],
            title: Some("Old Link".to_string()),
            valid_until: Some(Utc::now() - Duration::hours(2)),
            ..ShortUrlCreationInput::default()
        },
        &cfg,
    )
    .unwrap();
    let su2 = su_repo.create(&c2, None).await.expect("create su2");

    // Short URL 3: on default domain, tags [gamma]
    let c3 = validate_short_url_creation(
        ShortUrlCreationInput {
            long_url: "https://shlink.io/docs".to_string(),
            custom_slug: Some("docs".to_string()),
            tags: vec!["gamma".to_string()],
            crawlable: true,
            ..ShortUrlCreationInput::default()
        },
        &cfg,
    )
    .unwrap();
    let su3 = su_repo.create(&c3, None).await.expect("create su3");

    // Record visits on su1 (2 human + 1 bot = 3 total -> reaches max_visits=2!)
    for (ua, ip) in
        [("Mozilla/5.0", "1.1.1.1"), ("Mozilla/5.0", "1.1.1.2"), ("Googlebot/2.1", "66.249.66.1")]
    {
        visit_repo
            .record_visit(&RecordVisitInput {
                short_url_id: Some(su1.id),
                visit_type: VisitType::ValidShortUrl,
                visitor: Visitor::from_params(
                    ua,
                    "",
                    Some(ip),
                    "http://localhost/guide",
                    None,
                    None,
                ),
                date: Utc::now(),
            })
            .await
            .expect("record visit");
    }
    // 1 human visit on su3
    visit_repo
        .record_visit(&RecordVisitInput {
            short_url_id: Some(su3.id),
            visit_type: VisitType::ValidShortUrl,
            visitor: Visitor::from_params(
                "Mozilla/5.0",
                "",
                Some("2.2.2.2"),
                "http://localhost/docs",
                None,
                None,
            ),
            date: Utc::now(),
        })
        .await
        .expect("record su3 visit");

    // Test searchTerm (case-insensitive across title/url/domain/tags)
    let (res, _) = su_repo
        .list(
            &ListShortUrlsParams {
                search_term: Some("RUST GUIDE".to_string()),
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("list searchTerm");
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].id, su1.id);

    // Search by tag name via searchTerm
    let (res_tag_search, _) = su_repo
        .list(
            &ListShortUrlsParams {
                search_term: Some("GAMMA".to_string()),
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("list searchTerm tag");
    assert_eq!(res_tag_search.len(), 2);

    // tagsMode=all vs any
    let (tags_all, _) = su_repo
        .list(
            &ListShortUrlsParams {
                tags: vec!["alpha".to_string(), "beta".to_string()],
                tags_mode: TagsMode::All,
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("tags all");
    assert_eq!(tags_all.len(), 1);
    assert_eq!(tags_all[0].id, su1.id);

    let (tags_any, _) = su_repo
        .list(
            &ListShortUrlsParams {
                tags: vec!["alpha".to_string(), "gamma".to_string()],
                tags_mode: TagsMode::Any,
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("tags any");
    assert_eq!(tags_any.len(), 3);

    // excludeTags=any & all
    let (excl_any, _) = su_repo
        .list(
            &ListShortUrlsParams {
                exclude_tags: vec!["beta".to_string()],
                exclude_tags_mode: TagsMode::Any,
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("exclude any");
    assert_eq!(excl_any.len(), 1);
    assert_eq!(excl_any[0].id, su3.id);

    let (excl_all, _) = su_repo
        .list(
            &ListShortUrlsParams {
                exclude_tags: vec!["alpha".to_string(), "beta".to_string()],
                exclude_tags_mode: TagsMode::All,
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("exclude all");
    assert_eq!(excl_all.len(), 2); // su2 & su3 kept

    // excludeMaxVisitsReached & excludePastValidUntil
    let (active_only, _) = su_repo
        .list(
            &ListShortUrlsParams {
                exclude_max_visits_reached: true,
                exclude_past_valid_until: true,
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("active only");
    assert_eq!(active_only.len(), 1);
    assert_eq!(active_only[0].id, su3.id);

    // domain=DEFAULT vs custom domain
    let (default_dom_list, _) = su_repo
        .list(
            &ListShortUrlsParams {
                domain: Some(DEFAULT_AUTHORITY.to_string()),
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("default domain filter");
    assert_eq!(default_dom_list.len(), 2);

    // apiKeyName & role scoping
    let (by_ak_name, _) = su_repo
        .list(
            &ListShortUrlsParams {
                api_key_name: Some("author-key".to_string()),
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("apiKeyName");
    assert_eq!(by_ak_name.len(), 1);
    assert_eq!(by_ak_name[0].id, su1.id);

    let (scoped_author, _) = su_repo
        .list(&ListShortUrlsParams::default(), Some(&author_key))
        .await
        .expect("author scoped");
    assert_eq!(scoped_author.len(), 1);
    assert_eq!(scoped_author[0].id, su1.id);

    let (scoped_dom, _) =
        su_repo.list(&ListShortUrlsParams::default(), Some(&dom_key)).await.expect("dom scoped");
    assert_eq!(scoped_dom.len(), 1);
    assert_eq!(scoped_dom[0].id, su2.id);

    // Ordering by visits-DESC and nonBotVisits-DESC + pagination -1
    let (by_visits, pag_all) = su_repo
        .list(
            &ListShortUrlsParams {
                items_per_page: ALL_ITEMS_PER_PAGE,
                order_by: Ordering::new(ShortUrlOrderableField::Visits, OrderDirection::Desc),
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("order by visits");
    assert_eq!(pag_all.pages_count, 1);
    assert_eq!(pag_all.total_items, 3);
    assert_eq!(by_visits[0].id, su1.id);
    assert_eq!(by_visits[0].visits_summary.total, 3);
    assert_eq!(by_visits[0].visits_summary.non_bots, 2);
    assert_eq!(by_visits[0].visits_summary.bots, 1);
    assert_eq!(by_visits[1].id, su3.id);

    // Crawlable short codes
    let crawlable = su_repo.list_crawlable_short_codes().await.expect("crawlable");
    assert_eq!(crawlable, vec!["docs".to_string(), "guide".to_string()]);

    // Tri-state update on su1: clear title, keep valid_since, replace tags
    let updated = su_repo
        .update(
            &ShortUrlIdentifier::new("guide", None),
            &ShortUrlEdition {
                title: TriState::Null,
                max_visits: TriState::Missing,
                tags: Some(vec!["updated-tag".to_string()]),
                ..ShortUrlEdition::default()
            },
            None,
        )
        .await
        .expect("update su1");
    assert_eq!(updated.title, None);
    assert_eq!(updated.max_visits, Some(2));
    assert_eq!(updated.tags, vec!["updated-tag".to_string()]);

    // Threshold deletion check (su1 has 3 visits >= threshold 2)
    let del_err = su_repo
        .delete(
            &ShortUrlIdentifier::new("guide", None),
            false,
            DeleteShortUrlsConfig { visits_threshold: 2, check_visits_threshold: true },
            None,
        )
        .await
        .expect_err("threshold blocks deletion");
    assert!(matches!(
        del_err,
        DbError::Core(CoreError::DeleteShortUrlThreshold { threshold: 2, .. })
    ));

    // Delete expired (dry run & actual with evaluate_max_visits = true -> su1 + su2)
    let dry_count = su_repo.delete_expired(true, true).await.expect("dry delete expired");
    assert_eq!(dry_count, 2);
    let deleted_expired = su_repo.delete_expired(true, false).await.expect("delete expired");
    assert_eq!(deleted_expired, 2);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn redirect_rules_tags_visits_domains_and_geolocation() {
    let pool = setup_sqlite_db(None).await;
    let su_repo = pool.short_urls();
    let rr_repo = pool.redirect_rules();
    let tag_repo = pool.tags();
    let visit_repo = pool.visits();
    let dom_repo = pool.domains();
    let geo_repo = pool.geolocation_updates();

    // Create short URLs
    let su_a = su_repo
        .create(
            &make_creation(
                "https://target-a.example",
                Some("aaa"),
                Some("links.test"),
                &["news", "tech"],
                ShortUrlMode::Strict,
            ),
            None,
        )
        .await
        .expect("create su_a");

    let su_b = su_repo
        .create(
            &make_creation(
                "https://target-b.example",
                Some("bbb"),
                None,
                &["tech"],
                ShortUrlMode::Strict,
            ),
            None,
        )
        .await
        .expect("create su_b");

    // Redirect rules replace + list
    let set_rules = rr_repo
        .set_rules(
            su_a.id,
            &[
                SetShortUrlRedirectRule {
                    long_url: "https://ios.example".to_string(),
                    conditions: vec![RedirectCondition {
                        condition_type: RedirectConditionType::Device,
                        match_key: None,
                        match_value: Some("ios".to_string()),
                    }],
                },
                SetShortUrlRedirectRule {
                    long_url: "https://es.example".to_string(),
                    conditions: vec![RedirectCondition {
                        condition_type: RedirectConditionType::Language,
                        match_key: None,
                        match_value: Some("es".to_string()),
                    }],
                },
            ],
        )
        .await
        .expect("set rules");
    assert_eq!(set_rules.len(), 2);
    assert_eq!(set_rules[0].priority, 1);
    assert_eq!(set_rules[1].priority, 2);

    // Replace again with 1 rule and verify replacement
    rr_repo
        .set_rules(
            su_a.id,
            &[SetShortUrlRedirectRule {
                long_url: "https://mobile.example".to_string(),
                conditions: vec![RedirectCondition {
                    condition_type: RedirectConditionType::Device,
                    match_key: None,
                    match_value: Some("mobile".to_string()),
                }],
            }],
        )
        .await
        .expect("replace rules");
    let listed_rules = rr_repo.list_rules(su_a.id).await.expect("list rules");
    assert_eq!(listed_rules.len(), 1);
    assert_eq!(listed_rules[0].long_url, "https://mobile.example");

    let su_a_reloaded = su_repo
        .find_one(&ShortUrlIdentifier::new("aaa", Some("links.test".to_string())), None)
        .await
        .expect("find su_a")
        .expect("exists");
    assert!(su_a_reloaded.has_redirect_rules);

    // Domain redirects & listing
    dom_repo
        .set_redirects(
            "only-redirects.test",
            &NotFoundRedirects::new(Some("https://base.example".to_string()), None, None),
            None,
        )
        .await
        .expect("set redirects");
    let domains = dom_repo.list_domains(None).await.expect("list domains");
    assert_eq!(domains.len(), 2);
    assert_eq!(domains[0].authority, "links.test");
    assert_eq!(domains[1].authority, "only-redirects.test");

    // Record visits: located, unlocated, empty location, bot, and orphan
    let loc_madrid = VisitLocationDto::new(
        "Madrid".to_string(),
        "ES".to_string(),
        "Spain".to_string(),
        40.41,
        -3.70,
        "Madrid".to_string(),
        "Europe/Madrid".to_string(),
    );
    let loc_empty = VisitLocationDto::new(
        String::new(),
        String::new(),
        String::new(),
        0.0,
        0.0,
        String::new(),
        String::new(),
    );

    let v1_id = visit_repo
        .record_visit(&RecordVisitInput {
            short_url_id: Some(su_a.id),
            visit_type: VisitType::ValidShortUrl,
            visitor: Visitor::from_params(
                "Mozilla/5.0",
                "https://ref.test",
                Some("1.2.3.4"),
                "https://links.test/aaa",
                Some(loc_madrid.clone()),
                Some("https://target-a.example"),
            ),
            date: Utc::now() - Duration::minutes(10),
        })
        .await
        .expect("v1");

    let v2_id = visit_repo
        .record_visit(&RecordVisitInput {
            short_url_id: Some(su_b.id),
            visit_type: VisitType::ValidShortUrl,
            visitor: Visitor::from_params(
                "curl/8.0",
                "",
                Some("5.6.7.8"),
                "http://localhost/bbb",
                None,
                Some("https://target-b.example"),
            ),
            date: Utc::now() - Duration::minutes(5),
        })
        .await
        .expect("v2");

    let v3_id = visit_repo
        .record_visit(&RecordVisitInput {
            short_url_id: None,
            visit_type: VisitType::InvalidShortUrl,
            visitor: Visitor::from_params(
                "Mozilla/5.0",
                "",
                Some("9.9.9.9"),
                "https://links.test/missing",
                Some(loc_empty),
                None,
            ),
            date: Utc::now(),
        })
        .await
        .expect("v3");

    // Global stats (with & without NO_ORPHAN_VISITS)
    let no_orphan_key = pool
        .api_keys()
        .create(&ApiKeyMeta::from_params(
            Some("no-orphan-raw".to_string()),
            Some("no-orphan".to_string()),
            None,
            vec![RoleDefinition::no_orphan_visits()],
        ))
        .await
        .expect("create no orphan key");

    let stats_admin = visit_repo.get_stats(None).await.expect("stats admin");
    assert_eq!(stats_admin.non_orphan_visits.total, 2);
    assert_eq!(stats_admin.non_orphan_visits.non_bots, 1);
    assert_eq!(stats_admin.non_orphan_visits.bots, 1);
    assert_eq!(stats_admin.orphan_visits.total, 1);

    let stats_restricted =
        visit_repo.get_stats(Some(&no_orphan_key)).await.expect("stats restricted");
    assert_eq!(stats_restricted.non_orphan_visits.total, 2);
    assert_eq!(stats_restricted.orphan_visits.total, 0);

    // Tag stats
    let (tag_stats, tag_pag) = tag_repo
        .list_tags_stats(
            &ListTagsParams {
                order_by: Ordering::new(TagOrderableField::Visits, OrderDirection::Desc),
                ..ListTagsParams::default()
            },
            None,
        )
        .await
        .expect("tag stats");
    assert_eq!(tag_pag.total_items, 2);
    assert_eq!(tag_stats[0].tag, "tech");
    assert_eq!(tag_stats[0].short_urls_count, 2);
    assert_eq!(tag_stats[0].visits_summary.total, 2);
    assert_eq!(tag_stats[0].visits_summary.non_bots, 1);
    assert_eq!(tag_stats[1].tag, "news");
    assert_eq!(tag_stats[1].short_urls_count, 1);
    assert_eq!(tag_stats[1].visits_summary.total, 1);

    // Tag rename & conflict
    tag_repo.rename("news", "breaking", None).await.expect("rename tag");
    assert!(matches!(
        tag_repo.rename("breaking", "tech", None).await.unwrap_err(),
        DbError::Core(CoreError::TagConflict { .. })
    ));

    // List visits by short url / tag / domain / orphan / non-orphan
    let (su_visits, _) = visit_repo
        .list_short_url_visits(
            &ShortUrlIdentifier::new("aaa", Some("links.test".to_string())),
            &ListVisitsParams::default(),
            None,
        )
        .await
        .expect("short url visits");
    assert_eq!(su_visits.len(), 1);
    assert_eq!(su_visits[0].visit_location.as_ref().unwrap().city_name, "Madrid");

    let (tag_visits, _) = visit_repo
        .list_tag_visits(
            "tech",
            &ListVisitsParams { exclude_bots: true, ..ListVisitsParams::default() },
            None,
        )
        .await
        .expect("tag visits");
    assert_eq!(tag_visits.len(), 1);

    let (dom_visits, _) = visit_repo
        .list_domain_visits("links.test", &ListVisitsParams::default(), None)
        .await
        .expect("domain visits");
    assert_eq!(dom_visits.len(), 1);

    let (orphan_visits, _) = visit_repo
        .list_orphan_visits(
            &ListOrphanVisitsParams {
                base: ListVisitsParams {
                    domain: Some("links.test".to_string()),
                    ..ListVisitsParams::default()
                },
                orphan_type: Some(OrphanVisitType::InvalidShortUrl),
            },
            "localhost:8080",
            None,
        )
        .await
        .expect("orphan visits");
    assert_eq!(orphan_visits.len(), 1);
    assert_eq!(orphan_visits[0].visit_type, VisitType::InvalidShortUrl);

    let (orphan_hidden, _) = visit_repo
        .list_orphan_visits(
            &ListOrphanVisitsParams::default(),
            "localhost:8080",
            Some(&no_orphan_key),
        )
        .await
        .expect("orphan hidden");
    assert_eq!(orphan_hidden.len(), 0);

    let (non_orphan, _) = visit_repo
        .list_non_orphan_visits(&ListVisitsParams::default(), None)
        .await
        .expect("non-orphan");
    assert_eq!(non_orphan.len(), 2);

    // Unlocated visits (retry=false -> v2 only; retry=true -> v2 & v3; all=true -> v1, v2, v3)
    let unloc = visit_repo.find_unlocated_visits(false, false, 0, 100).await.expect("unlocated");
    assert_eq!(unloc.iter().map(|v| v.id).collect::<Vec<_>>(), vec![v2_id]);

    let retry = visit_repo.find_unlocated_visits(true, false, 0, 100).await.expect("retry");
    assert_eq!(retry.iter().map(|v| v.id).collect::<Vec<_>>(), vec![v2_id, v3_id]);

    let all_v = visit_repo.find_unlocated_visits(false, true, 0, 100).await.expect("all");
    assert_eq!(all_v.iter().map(|v| v.id).collect::<Vec<_>>(), vec![v1_id, v2_id, v3_id]);

    visit_repo.set_visit_location(v2_id, &loc_madrid).await.expect("set visit location");
    assert_eq!(
        visit_repo.find_unlocated_visits(false, false, 0, 100).await.expect("after locate").len(),
        0
    );

    // iterate_visits_in_range
    let ranged =
        visit_repo.iterate_visits_in_range(&DateRange::default(), 0, 10).await.expect("iterate");
    assert_eq!(ranged.len(), 3);

    // Delete visits
    let del_su_v = visit_repo
        .delete_short_url_visits(
            &ShortUrlIdentifier::new("aaa", Some("links.test".to_string())),
            None,
        )
        .await
        .expect("delete su visits");
    assert_eq!(del_su_v, 1);

    let del_orph = visit_repo.delete_orphan_visits().await.expect("delete orphan visits");
    assert_eq!(del_orph, 1);

    let stats_after = visit_repo.get_stats(None).await.expect("stats after");
    assert_eq!(stats_after.non_orphan_visits.total, 1);
    assert_eq!(stats_after.orphan_visits.total, 0);

    // Imported short URL lookup
    let imported = ImportedShortUrl {
        source: ImportSource::Bitly,
        long_url: "https://bitly-imported.example".to_string(),
        short_code: "bit123".to_string(),
        created_at: Utc::now(),
        domain: None,
        tags: vec!["imported".to_string()],
        title: Some("Bitly Link".to_string()),
        meta: ImportedShortUrlMeta { valid_since: None, valid_until: None, max_visits: None },
        visits: vec![],
        redirect_rules: vec![ImportedRedirectRule {
            long_url: "https://example.com".to_string(),
            conditions: vec![],
        }],
        crawlable: true,
        forward_query: false,
    };
    let created_imp =
        su_repo.create_imported(&imported, ShortUrlMode::Strict).await.expect("create imported");
    assert!(created_imp.crawlable);
    assert!(!created_imp.forward_query);
    let found_imp = su_repo
        .find_by_imported_url("bitly", "bit123", None)
        .await
        .expect("find imported")
        .expect("found imported");
    assert_eq!(found_imp.id, created_imp.id);
    assert!(found_imp.crawlable);
    assert!(!found_imp.forward_query);

    // GeolocationUpdateRepo
    let started =
        geo_repo.insert_started("No download attempts", "fs-1").await.expect("insert started");
    assert_eq!(started.status, GeolocationDbUpdateStatus::InProgress);
    geo_repo.finish_error(started.id, "403 forbidden").await.expect("finish error");
    let started2 = geo_repo.insert_started("Retry", "fs-1").await.expect("insert started2");
    geo_repo.finish_success(started2.id).await.expect("finish success");
    let recent = geo_repo.recent_updates("fs-1", 10).await.expect("recent updates");
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].status, GeolocationDbUpdateStatus::Success);
    assert_eq!(recent[1].status, GeolocationDbUpdateStatus::Error);
    assert_eq!(recent[1].error.as_deref(), Some("403 forbidden"));

    // Delete tags
    let deleted_tags = tag_repo.delete(&["breaking".to_string()], None).await.expect("delete tag");
    assert_eq!(deleted_tags, 1);
}

#[tokio::test]
async fn sqlite_concurrent_writes_and_atomic_max_visits() {
    let dir = std::env::temp_dir().join(format!("shlink_db_conc_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let db_file = dir.join("concurrent.sqlite");
    let cfg = DbConfig {
        driver: DbDriver::Sqlite,
        host: String::new(),
        port: None,
        user: String::new(),
        password: String::new(),
        name: db_file.to_string_lossy().to_string(),
        unix_socket: None,
        use_encryption: false,
        tls_ca: None,
    };
    let pool = DatabasePool::connect(&cfg).await.expect("connect file sqlite");
    pool.migrate(None).await.expect("migrate file sqlite");

    // 1. 100 concurrent short URL creations with overlapping tags & custom domains
    let mut join_set = tokio::task::JoinSet::new();
    for i in 0..100_u32 {
        let p = pool.clone();
        join_set.spawn(async move {
            let domain = if i % 2 == 0 { Some("conc.test") } else { None };
            let creation = make_creation(
                &format!("https://concurrent.example/{i}"),
                None,
                domain,
                &["shared-tag", &format!("tag-{}", i % 5)],
                ShortUrlMode::Strict,
            );
            p.short_urls().create(&creation, None).await
        });
    }
    let mut created_count = 0_usize;
    while let Some(res) = join_set.join_next().await {
        res.expect("task join").expect("concurrent create succeeds without SQLITE_BUSY");
        created_count += 1;
    }
    assert_eq!(created_count, 100);

    // 2. Atomic max_visits check + record under 20 concurrent visitors with max_visits = 3
    let capped = pool
        .short_urls()
        .create(
            &make_creation("https://capped.example", Some("cap3"), None, &[], ShortUrlMode::Strict),
            None,
        )
        .await
        .expect("create capped");

    let mut visit_set = tokio::task::JoinSet::new();
    for i in 0..20_u32 {
        let p = pool.clone();
        let su_id = capped.id;
        visit_set.spawn(async move {
            p.visits()
                .record_visit_if_within_max(
                    su_id,
                    Some(3),
                    &RecordVisitInput {
                        short_url_id: Some(su_id),
                        visit_type: VisitType::ValidShortUrl,
                        visitor: Visitor::from_params(
                            "Mozilla/5.0",
                            "",
                            Some(&format!("10.0.0.{i}")),
                            "http://localhost/cap3",
                            None,
                            Some("https://capped.example"),
                        ),
                        date: Utc::now(),
                    },
                )
                .await
        });
    }
    let mut accepted = 0_usize;
    let mut rejected = 0_usize;
    while let Some(res) = visit_set.join_next().await {
        match res.expect("join visit").expect("record_visit_if_within_max ok") {
            Some(_) => accepted += 1,
            None => rejected += 1,
        }
    }
    assert_eq!(accepted, 3);
    assert_eq!(rejected, 17);

    let reloaded = pool
        .short_urls()
        .find_one(&ShortUrlIdentifier::new("cap3", None), None)
        .await
        .expect("find cap3")
        .expect("exists");
    assert_eq!(reloaded.visits_summary.total, 3);

    drop(pool);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn find_if_exists_strictness_and_like_wildcard_escaping() {
    let pool = setup_sqlite_db(None).await;
    let su_repo = pool.short_urls();
    let tag_repo = pool.tags();

    // An omitted domain and no tags do not constrain the PHP lookup.
    let tagged_custom = su_repo
        .create(
            &make_creation(
                "https://strict-match.example",
                Some("sm1"),
                Some("custom.test"),
                &["100%_tag"],
                ShortUrlMode::Strict,
            ),
            None,
        )
        .await
        .expect("create tagged custom");

    let mut query_default_untagged =
        make_creation("https://strict-match.example", None, None, &[], ShortUrlMode::Strict);
    query_default_untagged.find_if_exists = true;
    let default_untagged = su_repo
        .create(&query_default_untagged, None)
        .await
        .expect("omitted tags and domain do not constrain PHP lookup");
    assert_eq!(default_untagged.id, tagged_custom.id);
    let reused =
        su_repo.create(&query_default_untagged, None).await.expect("reuses default untagged");
    assert_eq!(reused.id, default_untagged.id);

    // 2. LIKE wildcard escaping for %, _, \ across ShortUrlRepo & TagRepo
    let cfg = UrlShortenerConfig::default();
    let literal_su = su_repo
        .create(
            &validate_short_url_creation(
                ShortUrlCreationInput {
                    long_url: "https://example.org/literal".to_string(),
                    custom_slug: Some("lit1".to_string()),
                    title: Some(r"100% real_deal\path".to_string()),
                    tags: vec!["100%_real".to_string(), "100x_fake".to_string()],
                    ..ShortUrlCreationInput::default()
                },
                &cfg,
            )
            .unwrap(),
            None,
        )
        .await
        .expect("create literal");

    let _decoy_su = su_repo
        .create(
            &validate_short_url_creation(
                ShortUrlCreationInput {
                    long_url: "https://example.org/decoy".to_string(),
                    custom_slug: Some("dec1".to_string()),
                    title: Some("1000 realXdealYpath".to_string()),
                    ..ShortUrlCreationInput::default()
                },
                &cfg,
            )
            .unwrap(),
            None,
        )
        .await
        .expect("create decoy");

    let (found, _) = su_repo
        .list(
            &ListShortUrlsParams {
                search_term: Some(r"100% real_deal\".to_string()),
                ..ListShortUrlsParams::default()
            },
            None,
        )
        .await
        .expect("search literal wildcards");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, literal_su.id);

    let (found_tags, _) = tag_repo
        .list_tags(
            &ListTagsParams { search_term: Some("100%_".to_string()), ..ListTagsParams::default() },
            None,
        )
        .await
        .expect("tag search literal wildcards");
    assert_eq!(found_tags, vec!["100%_real".to_string(), "100%_tag".to_string()]);
}

#[tokio::test]
async fn key_storage_redaction_and_unknown_role_fail_closed() {
    let pool = setup_sqlite_db(Some("private-secret")).await;
    let repo = pool.api_keys();
    let DatabasePool::Sqlite(ref sql) = pool else { unreachable!() };
    let key = repo.find_by_raw_key("private-secret").await.unwrap().unwrap();
    assert_ne!(key.name.as_deref(), Some("private-secret"));
    sqlx::query("UPDATE api_keys SET name='private-secret' WHERE id=?")
        .bind(key.id)
        .execute(sql)
        .await
        .unwrap();
    pool.migrate(None).await.unwrap();
    assert_ne!(
        repo.find_by_raw_key("private-secret").await.unwrap().unwrap().name.as_deref(),
        Some("private-secret")
    );
    sqlx::query(
        "INSERT INTO api_key_roles(api_key_id,role_name,meta) VALUES (?,'FUTURE_ROLE','{}')",
    )
    .bind(key.id)
    .execute(sql)
    .await
    .unwrap();
    assert!(repo.find_by_raw_key("private-secret").await.is_err());
}

#[tokio::test]
async fn concurrent_patch_and_visit_purge_preserve_invariants() {
    let pool = setup_sqlite_db(None).await;
    let repo = pool.short_urls();
    let url = repo
        .create(
            &make_creation("https://old.example", Some("race"), None, &[], ShortUrlMode::Strict),
            None,
        )
        .await
        .unwrap();
    let ident = ShortUrlIdentifier::new("race", None);
    let a = ShortUrlEdition { title: TriState::Value("title".into()), ..Default::default() };
    let b = ShortUrlEdition { long_url: Some("https://new.example".into()), ..Default::default() };
    let (first, second) =
        tokio::join!(repo.update(&ident, &a, None), repo.update(&ident, &b, None));
    first.unwrap();
    second.unwrap();
    let entity = repo.find_one(&ident, None).await.unwrap().unwrap();
    assert_eq!(entity.title.as_deref(), Some("title"));
    assert_eq!(entity.original_url, "https://new.example");
    let visits = pool.visits();
    let input = RecordVisitInput {
        short_url_id: Some(url.id),
        visit_type: VisitType::ValidShortUrl,
        visitor: Visitor::empty(),
        date: Utc::now(),
    };
    for _ in 0..10 {
        let (record, deleted) =
            tokio::join!(visits.record_visit(&input), visits.delete_short_url_visits(&ident, None));
        record.unwrap();
        deleted.unwrap();
        let entity = repo.find_one(&ident, None).await.unwrap().unwrap();
        let DatabasePool::Sqlite(ref sql) = pool else { unreachable!() };
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM visits").fetch_one(sql).await.unwrap();
        assert_eq!(entity.visits_summary.total, u64::try_from(count).unwrap());
    }
}

#[tokio::test]
async fn orphan_filter_matches_authority_only_and_download_lease_is_exclusive() {
    let pool = setup_sqlite_db(None).await;
    let visits = pool.visits();
    for url in [
        "https://host.test/path",
        "http://other.test/host.test",
        "http://sub.host.test/",
        "http://other.test/?redirect=host.test",
    ] {
        visits
            .record_visit(&RecordVisitInput {
                short_url_id: None,
                visit_type: VisitType::InvalidShortUrl,
                visitor: Visitor::from_params("", "", None, url, None, None),
                date: Utc::now(),
            })
            .await
            .unwrap();
    }
    let mut params = ListOrphanVisitsParams::default();
    params.base.domain = Some("host.test".into());
    let (rows, page) = visits.list_orphan_visits(&params, "default.test", None).await.unwrap();
    assert_eq!((rows.len(), page.total_items), (1, 1));
    let geo = pool.geolocation_updates();
    let (a, b) =
        tokio::join!(geo.insert_started("first", "shared"), geo.insert_started("second", "shared"));
    assert_ne!(a.is_ok(), b.is_ok());
}

#[tokio::test]
async fn loose_mode_preflight_checks_existing_case_collisions() {
    let pool = setup_sqlite_db(None).await;
    let repo = pool.short_urls();
    repo.create(
        &make_creation("https://one.example", Some("MiXeD"), None, &[], ShortUrlMode::Strict),
        None,
    )
    .await
    .unwrap();
    repo.check_loose_codes().await.unwrap();
    assert!(
        repo.create(
            &make_creation("https://two.example", Some("mixed"), None, &[], ShortUrlMode::Loose),
            None
        )
        .await
        .is_err()
    );
    repo.create(
        &make_creation("https://two.example", Some("mixed"), None, &[], ShortUrlMode::Strict),
        None,
    )
    .await
    .unwrap();
    assert!(repo.check_loose_codes().await.is_err());
}

#[tokio::test]
async fn zero_visit_limit_writes_nothing() {
    let pool = setup_sqlite_db(None).await;
    let capped = pool
        .short_urls()
        .create(
            &make_creation("https://zero.example", Some("pause"), None, &[], ShortUrlMode::Strict),
            None,
        )
        .await
        .unwrap();
    let zero = pool
        .visits()
        .record_visit_if_within_max(
            capped.id,
            Some(0),
            &RecordVisitInput {
                short_url_id: Some(capped.id),
                visit_type: VisitType::ValidShortUrl,
                visitor: Visitor::empty(),
                date: Utc::now(),
            },
        )
        .await
        .unwrap();
    assert_eq!(zero, None);
    assert_eq!(pool.visits().get_stats(None).await.unwrap().non_orphan_visits.total, 0);
}
