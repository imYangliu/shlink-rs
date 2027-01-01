use chrono::Utc;
use shlink_core::DbDriver;
use tracing::info;

use crate::dialect::{MssqlParam, mssql_execute, mssql_fetch_optional, to_naive_utc};
use crate::error::{DbError, DbResult};
use crate::pool::{DatabasePool, MssqlConn};

const MIGRATION_0001_VERSION: &str = "0001_initial_schema";
const MIGRATION_0002_VERSION: &str = "0002_mssql_nvarchar_max";

impl DatabasePool {
    /// Run idempotent schema migrations across the active database engine (`_shlink_migrations`)
    /// and optionally seed `INITIAL_API_KEY` if `api_keys` is empty.
    pub async fn migrate(&self, initial_api_key: Option<&str>) -> DbResult<()> {
        match self {
            Self::Sqlite(pool) => migrate_sqlite(pool).await?,
            Self::Postgres(pool) => migrate_postgres(pool).await?,
            Self::Mysql(pool) | Self::Maria(pool) => migrate_mysql(pool, self.driver()).await?,
            Self::Mssql(pool) => {
                let mut conn = pool.get().await.map_err(|e| DbError::Pool(e.to_string()))?;
                conn.dirty_tx = true;
                conn.client.simple_query("BEGIN TRAN; DECLARE @r int; EXEC @r=sp_getapplock @Resource='shlink_schema', @LockMode='Exclusive', @LockOwner='Transaction', @LockTimeout=60000; IF @r < 0 THROW 50000, 'Migration lock failed', 1;").await?.into_results().await?;
                migrate_mssql(&mut conn).await?;
                conn.client.simple_query("COMMIT TRAN").await?.into_results().await?;
                conn.dirty_tx = false;
            }
        }

        self.api_keys().redact_legacy_names().await?;
        if let Some(raw_key) = initial_api_key.map(str::trim).filter(|k| !k.is_empty()) {
            let created = self.api_keys().create_initial(raw_key).await?;
            if created.is_some() {
                info!("seeded INITIAL_API_KEY into api_keys");
            }
        }

        Ok(())
    }
}

async fn migrate_sqlite(pool: &sqlx::SqlitePool) -> DbResult<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _shlink_migrations (
            version VARCHAR(64) PRIMARY KEY,
            applied_at TEXT NOT NULL
        )",
    )
    .execute(&mut *tx)
    .await?;

    let existing_0001: Option<String> =
        sqlx::query_scalar("SELECT version FROM _shlink_migrations WHERE version = ?")
            .bind(MIGRATION_0001_VERSION)
            .fetch_optional(&mut *tx)
            .await?;

    if existing_0001.is_none() {
        for stmt in SQLITE_DDL {
            sqlx::query(stmt).execute(&mut *tx).await?;
        }
        sqlx::query("INSERT INTO _shlink_migrations (version, applied_at) VALUES (?, ?)")
            .bind(MIGRATION_0001_VERSION)
            .bind(to_naive_utc(Utc::now()))
            .execute(&mut *tx)
            .await?;
    }

    let existing_0002: Option<String> =
        sqlx::query_scalar("SELECT version FROM _shlink_migrations WHERE version = ?")
            .bind(MIGRATION_0002_VERSION)
            .fetch_optional(&mut *tx)
            .await?;
    if existing_0002.is_none() {
        sqlx::query("INSERT OR IGNORE INTO _shlink_migrations (version, applied_at) VALUES (?, ?)")
            .bind(MIGRATION_0002_VERSION)
            .bind(to_naive_utc(Utc::now()))
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("CREATE TABLE IF NOT EXISTS import_visits (fingerprint VARCHAR(64) PRIMARY KEY, visit_id BIGINT NOT NULL, FOREIGN KEY(visit_id) REFERENCES visits(id) ON DELETE CASCADE)").execute(&mut *tx).await?;
    sqlx::query("INSERT INTO _shlink_migrations(version,applied_at) VALUES ('0003_import_visits',?) ON CONFLICT(version) DO NOTHING").bind(to_naive_utc(Utc::now())).execute(&mut *tx).await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS IDX_visits_short_url_id_id ON visits (short_url_id, id)",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS IDX_visits_type_id ON visits (type, id)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO _shlink_migrations(version,applied_at) VALUES ('0004_visits_indexes',?) ON CONFLICT(version) DO NOTHING").bind(to_naive_utc(Utc::now())).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn migrate_postgres(pool: &sqlx::PgPool) -> DbResult<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(173504281)").execute(&mut *tx).await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _shlink_migrations (
            version VARCHAR(64) PRIMARY KEY,
            applied_at TIMESTAMP(0) NOT NULL
        )",
    )
    .execute(&mut *tx)
    .await?;

    let existing_0001: Option<String> =
        sqlx::query_scalar("SELECT version FROM _shlink_migrations WHERE version = $1")
            .bind(MIGRATION_0001_VERSION)
            .fetch_optional(&mut *tx)
            .await?;

    if existing_0001.is_none() {
        for stmt in POSTGRES_DDL {
            sqlx::query(stmt).execute(&mut *tx).await?;
        }
        sqlx::query("INSERT INTO _shlink_migrations (version, applied_at) VALUES ($1, $2)")
            .bind(MIGRATION_0001_VERSION)
            .bind(to_naive_utc(Utc::now()))
            .execute(&mut *tx)
            .await?;
    }

    let existing_0002: Option<String> =
        sqlx::query_scalar("SELECT version FROM _shlink_migrations WHERE version = $1")
            .bind(MIGRATION_0002_VERSION)
            .fetch_optional(&mut *tx)
            .await?;
    if existing_0002.is_none() {
        sqlx::query(
            "INSERT INTO _shlink_migrations (version, applied_at) VALUES ($1, $2) ON CONFLICT (version) DO NOTHING",
        )
        .bind(MIGRATION_0002_VERSION)
        .bind(to_naive_utc(Utc::now()))
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("CREATE TABLE IF NOT EXISTS import_visits (fingerprint VARCHAR(64) PRIMARY KEY, visit_id BIGINT NOT NULL, FOREIGN KEY(visit_id) REFERENCES visits(id) ON DELETE CASCADE)").execute(&mut *tx).await?;
    sqlx::query("INSERT INTO _shlink_migrations(version,applied_at) VALUES ('0003_import_visits',$1) ON CONFLICT(version) DO NOTHING").bind(to_naive_utc(Utc::now())).execute(&mut *tx).await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS IDX_visits_short_url_id_id ON visits (short_url_id, id)",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS IDX_visits_type_id ON visits (type, id)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO _shlink_migrations(version,applied_at) VALUES ('0004_visits_indexes',$1) ON CONFLICT(version) DO NOTHING").bind(to_naive_utc(Utc::now())).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn migrate_mysql(pool: &sqlx::MySqlPool, driver: DbDriver) -> DbResult<()> {
    let mut tx = pool.acquire().await?.detach();
    let got: i64 = sqlx::query_scalar("SELECT CAST(GET_LOCK('shlink_schema',60) AS SIGNED)")
        .fetch_one(&mut tx)
        .await?;
    if got != 1 {
        return Err(DbError::Pool("schema lock timeout".into()));
    }
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _shlink_migrations (
            version VARCHAR(64) PRIMARY KEY,
            applied_at DATETIME(0) NOT NULL
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    )
    .execute(&mut tx)
    .await?;

    let existing_0001: Option<String> =
        sqlx::query_scalar("SELECT version FROM _shlink_migrations WHERE version = ?")
            .bind(MIGRATION_0001_VERSION)
            .fetch_optional(&mut tx)
            .await?;

    if existing_0001.is_none() {
        // MySQL/MariaDB implicitly commits DDL; execute sequentially outside a transaction.
        for stmt in MYSQL_DDL {
            sqlx::query(stmt).execute(&mut tx).await?;
        }

        sqlx::query("INSERT IGNORE INTO _shlink_migrations (version, applied_at) VALUES (?, ?)")
            .bind(MIGRATION_0001_VERSION)
            .bind(to_naive_utc(Utc::now()))
            .execute(&mut tx)
            .await?;
        info!(driver = %driver, "applied migration {MIGRATION_0001_VERSION}");
    }

    let existing_0002: Option<String> =
        sqlx::query_scalar("SELECT version FROM _shlink_migrations WHERE version = ?")
            .bind(MIGRATION_0002_VERSION)
            .fetch_optional(&mut tx)
            .await?;
    if existing_0002.is_none() {
        sqlx::query("INSERT IGNORE INTO _shlink_migrations (version, applied_at) VALUES (?, ?)")
            .bind(MIGRATION_0002_VERSION)
            .bind(to_naive_utc(Utc::now()))
            .execute(&mut tx)
            .await?;
    }
    sqlx::query("CREATE TABLE IF NOT EXISTS import_visits (fingerprint VARCHAR(64) PRIMARY KEY, visit_id BIGINT NOT NULL, FOREIGN KEY(visit_id) REFERENCES visits(id) ON DELETE CASCADE)").execute(&mut tx).await?;
    sqlx::query(
        "INSERT IGNORE INTO _shlink_migrations(version,applied_at) VALUES ('0003_import_visits',?)",
    )
    .bind(to_naive_utc(Utc::now()))
    .execute(&mut tx)
    .await?;
    let idx1_exists: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM INFORMATION_SCHEMA.STATISTICS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'visits' AND INDEX_NAME = 'IDX_visits_short_url_id_id' LIMIT 1",
    )
    .fetch_optional(&mut tx)
    .await?;
    if idx1_exists.is_none() {
        sqlx::query("CREATE INDEX IDX_visits_short_url_id_id ON visits (short_url_id, id)")
            .execute(&mut tx)
            .await?;
    }
    let idx2_exists: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM INFORMATION_SCHEMA.STATISTICS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'visits' AND INDEX_NAME = 'IDX_visits_type_id' LIMIT 1",
    )
    .fetch_optional(&mut tx)
    .await?;
    if idx2_exists.is_none() {
        sqlx::query("CREATE INDEX IDX_visits_type_id ON visits (type, id)")
            .execute(&mut tx)
            .await?;
    }
    sqlx::query(
        "INSERT IGNORE INTO _shlink_migrations(version,applied_at) VALUES ('0004_visits_indexes',?)",
    )
    .bind(to_naive_utc(Utc::now()))
    .execute(&mut tx)
    .await?;
    Ok(())
}

async fn migrate_mssql(conn: &mut MssqlConn) -> DbResult<()> {
    mssql_execute(
        conn,
        "IF OBJECT_ID(N'dbo._shlink_migrations', N'U') IS NULL
        CREATE TABLE _shlink_migrations (
            version NVARCHAR(64) NOT NULL PRIMARY KEY,
            applied_at DATETIME2(0) NOT NULL
        )",
        &[],
    )
    .await?;

    let existing_0001 = mssql_fetch_optional(
        conn,
        "SELECT version FROM _shlink_migrations WHERE version = @P1",
        &[MssqlParam::String(MIGRATION_0001_VERSION.to_string())],
    )
    .await?;

    if existing_0001.is_none() {
        run_mssql_migration_tx(conn, MIGRATION_0001_VERSION, MSSQL_DDL).await?;
    }

    let existing_0002 = mssql_fetch_optional(
        conn,
        "SELECT version FROM _shlink_migrations WHERE version = @P1",
        &[MssqlParam::String(MIGRATION_0002_VERSION.to_string())],
    )
    .await?;

    if existing_0002.is_none() {
        run_mssql_migration_tx(conn, MIGRATION_0002_VERSION, MSSQL_0002_DDL).await?;
    }

    mssql_execute(conn,"IF OBJECT_ID(N'dbo.import_visits',N'U') IS NULL CREATE TABLE import_visits(fingerprint VARCHAR(64) PRIMARY KEY,visit_id BIGINT NOT NULL REFERENCES visits(id) ON DELETE CASCADE)",&[]).await?;
    mssql_execute(conn,"IF NOT EXISTS(SELECT 1 FROM _shlink_migrations WHERE version='0003_import_visits') INSERT INTO _shlink_migrations(version,applied_at) VALUES ('0003_import_visits',SYSUTCDATETIME())",&[]).await?;
    mssql_execute(conn,"IF NOT EXISTS (SELECT 1 FROM sys.indexes WHERE name = N'IDX_visits_short_url_id_id' AND object_id = OBJECT_ID(N'dbo.visits')) CREATE INDEX IDX_visits_short_url_id_id ON visits (short_url_id, id)",&[]).await?;
    mssql_execute(conn,"IF NOT EXISTS (SELECT 1 FROM sys.indexes WHERE name = N'IDX_visits_type_id' AND object_id = OBJECT_ID(N'dbo.visits')) CREATE INDEX IDX_visits_type_id ON visits ([type], id)",&[]).await?;
    mssql_execute(conn,"IF NOT EXISTS(SELECT 1 FROM _shlink_migrations WHERE version='0004_visits_indexes') INSERT INTO _shlink_migrations(version,applied_at) VALUES ('0004_visits_indexes',SYSUTCDATETIME())",&[]).await?;
    Ok(())
}

async fn run_mssql_migration_tx(
    conn: &mut MssqlConn,
    version: &str,
    stmts: &[&str],
) -> DbResult<()> {
    conn.client.simple_query("BEGIN TRAN").await?.into_results().await?;
    conn.dirty_tx = true;

    let res: DbResult<()> = async {
        for stmt in stmts {
            mssql_execute(conn, stmt, &[]).await?;
        }
        mssql_execute(
            conn,
            "INSERT INTO _shlink_migrations (version, applied_at) VALUES (@P1, @P2)",
            &[
                MssqlParam::String(version.to_string()),
                MssqlParam::DateTime(to_naive_utc(Utc::now())),
            ],
        )
        .await?;
        Ok(())
    }
    .await;

    match res {
        Ok(()) => {
            conn.client.simple_query("COMMIT TRAN").await?.into_results().await?;
            conn.dirty_tx = false;
            Ok(())
        }
        Err(err) => {
            if conn.client.simple_query("IF @@TRANCOUNT > 0 ROLLBACK TRAN").await.is_ok() {
                conn.dirty_tx = false;
            }
            Err(err)
        }
    }
}

const SQLITE_DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS domains (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        authority VARCHAR(255) NOT NULL,
        base_url_redirect TEXT NULL,
        regular_not_found_redirect TEXT NULL,
        invalid_short_url_redirect TEXT NULL,
        CONSTRAINT UQ_domains_authority UNIQUE (authority)
    )",
    "CREATE TABLE IF NOT EXISTS api_keys (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        key VARCHAR(255) NOT NULL,
        name VARCHAR(255) NULL,
        expiration_date TEXT NULL,
        enabled INTEGER NOT NULL DEFAULT 1,
        CONSTRAINT UQ_api_keys_key UNIQUE (key),
        CONSTRAINT UQ_api_keys_name UNIQUE (name)
    )",
    "CREATE TABLE IF NOT EXISTS api_key_roles (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        role_name VARCHAR(255) NOT NULL,
        meta TEXT NOT NULL,
        api_key_id BIGINT NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
        CONSTRAINT UQ_role_plus_api_key UNIQUE (role_name, api_key_id)
    )",
    "CREATE TABLE IF NOT EXISTS short_urls (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        original_url TEXT NOT NULL,
        long_url_hash BLOB NOT NULL,
        short_code VARCHAR(255) NOT NULL,
        date_created TEXT NOT NULL,
        valid_since TEXT NULL,
        valid_until TEXT NULL,
        max_visits INTEGER NULL,
        import_source VARCHAR(255) NULL,
        import_original_short_code VARCHAR(255) NULL,
        domain_id BIGINT NULL REFERENCES domains(id) ON DELETE RESTRICT,
        author_api_key_id BIGINT NULL REFERENCES api_keys(id) ON DELETE SET NULL,
        title VARCHAR(512) NULL,
        title_was_auto_resolved INTEGER NOT NULL DEFAULT 0,
        crawlable INTEGER NOT NULL DEFAULT 0,
        forward_query INTEGER NOT NULL DEFAULT 1,
        CONSTRAINT unique_short_code_plus_domain UNIQUE (short_code, domain_id)
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS unique_short_code_default_domain ON short_urls (short_code) WHERE domain_id IS NULL",
    "CREATE INDEX IF NOT EXISTS IDX_long_url_hash ON short_urls (long_url_hash)",
    "CREATE TABLE IF NOT EXISTS tags (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name VARCHAR(255) NOT NULL,
        CONSTRAINT UQ_tags_name UNIQUE (name)
    )",
    "CREATE TABLE IF NOT EXISTS short_urls_in_tags (
        short_url_id BIGINT NOT NULL REFERENCES short_urls(id) ON DELETE CASCADE,
        tag_id BIGINT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
        PRIMARY KEY (short_url_id, tag_id)
    )",
    "CREATE TABLE IF NOT EXISTS visit_locations (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        country_code VARCHAR(255) NULL,
        country_name VARCHAR(255) NULL,
        region_name VARCHAR(255) NULL,
        city_name VARCHAR(255) NULL,
        timezone VARCHAR(255) NULL,
        lat REAL NOT NULL,
        lon REAL NOT NULL,
        is_empty INTEGER NOT NULL DEFAULT 0
    )",
    "CREATE TABLE IF NOT EXISTS visits (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        referer VARCHAR(1024) NULL,
        date TEXT NOT NULL,
        remote_addr VARCHAR(256) NULL,
        user_agent VARCHAR(512) NULL,
        short_url_id BIGINT NULL REFERENCES short_urls(id) ON DELETE CASCADE,
        visit_location_id BIGINT NULL REFERENCES visit_locations(id) ON DELETE SET NULL,
        visited_url VARCHAR(2048) NULL,
        type VARCHAR(255) NOT NULL,
        potential_bot INTEGER NOT NULL DEFAULT 0,
        redirect_url VARCHAR(2048) NULL
    )",
    "CREATE INDEX IF NOT EXISTS IDX_visits_date ON visits (date)",
    "CREATE INDEX IF NOT EXISTS visits_potential_bot_IDX ON visits (potential_bot)",
    "CREATE TABLE IF NOT EXISTS short_url_visits_counts (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        potential_bot INTEGER NOT NULL DEFAULT 0,
        count BIGINT NOT NULL DEFAULT 1,
        slot_id INTEGER NOT NULL,
        short_url_id BIGINT NOT NULL REFERENCES short_urls(id) ON DELETE CASCADE,
        CONSTRAINT UQ_slot_per_short_url UNIQUE (short_url_id, potential_bot, slot_id)
    )",
    "CREATE TABLE IF NOT EXISTS orphan_visits_counts (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        potential_bot INTEGER NOT NULL DEFAULT 0,
        count BIGINT NOT NULL DEFAULT 1,
        slot_id INTEGER NOT NULL,
        CONSTRAINT UQ_slot UNIQUE (potential_bot, slot_id)
    )",
    "CREATE TABLE IF NOT EXISTS short_url_redirect_rules (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        priority INTEGER NOT NULL DEFAULT 1,
        long_url TEXT NOT NULL,
        short_url_id BIGINT NOT NULL REFERENCES short_urls(id) ON DELETE CASCADE
    )",
    "CREATE TABLE IF NOT EXISTS redirect_conditions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        type VARCHAR(255) NOT NULL,
        match_key VARCHAR(512) NULL,
        match_value VARCHAR(512) NULL
    )",
    "CREATE TABLE IF NOT EXISTS redirect_conditions_in_short_url_redirect_rules (
        short_url_redirect_rule_id BIGINT NOT NULL REFERENCES short_url_redirect_rules(id) ON DELETE CASCADE,
        redirect_condition_id BIGINT NOT NULL REFERENCES redirect_conditions(id) ON DELETE CASCADE,
        PRIMARY KEY (short_url_redirect_rule_id, redirect_condition_id)
    )",
    "CREATE TABLE IF NOT EXISTS geolocation_db_updates (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        date_created TEXT NOT NULL,
        date_updated TEXT NULL,
        status VARCHAR(128) NOT NULL,
        error VARCHAR(1024) NULL,
        reason VARCHAR(1024) NOT NULL,
        filesystem_id VARCHAR(512) NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS IDX_geolocation_date_updated ON geolocation_db_updates (date_updated)",
    "CREATE INDEX IF NOT EXISTS IDX_geolocation_status_filesystem ON geolocation_db_updates (status, filesystem_id)",
];

const POSTGRES_DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS domains (
        id BIGSERIAL PRIMARY KEY,
        authority VARCHAR(255) NOT NULL,
        base_url_redirect TEXT NULL,
        regular_not_found_redirect TEXT NULL,
        invalid_short_url_redirect TEXT NULL,
        CONSTRAINT UQ_domains_authority UNIQUE (authority)
    )",
    "CREATE TABLE IF NOT EXISTS api_keys (
        id BIGSERIAL PRIMARY KEY,
        \"key\" VARCHAR(255) NOT NULL,
        name VARCHAR(255) NULL,
        expiration_date TIMESTAMP(0) NULL,
        enabled BOOLEAN NOT NULL DEFAULT TRUE,
        CONSTRAINT UQ_api_keys_key UNIQUE (\"key\"),
        CONSTRAINT UQ_api_keys_name UNIQUE (name)
    )",
    "CREATE TABLE IF NOT EXISTS api_key_roles (
        id BIGSERIAL PRIMARY KEY,
        role_name VARCHAR(255) NOT NULL,
        meta TEXT NOT NULL,
        api_key_id BIGINT NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
        CONSTRAINT UQ_role_plus_api_key UNIQUE (role_name, api_key_id)
    )",
    "CREATE TABLE IF NOT EXISTS short_urls (
        id BIGSERIAL PRIMARY KEY,
        original_url TEXT NOT NULL,
        long_url_hash BYTEA NOT NULL,
        short_code VARCHAR(255) NOT NULL,
        date_created TIMESTAMP(0) NOT NULL,
        valid_since TIMESTAMP(0) NULL,
        valid_until TIMESTAMP(0) NULL,
        max_visits INT NULL,
        import_source VARCHAR(255) NULL,
        import_original_short_code VARCHAR(255) NULL,
        domain_id BIGINT NULL REFERENCES domains(id) ON DELETE RESTRICT,
        author_api_key_id BIGINT NULL REFERENCES api_keys(id) ON DELETE SET NULL,
        title VARCHAR(512) NULL,
        title_was_auto_resolved BOOLEAN NOT NULL DEFAULT FALSE,
        crawlable BOOLEAN NOT NULL DEFAULT FALSE,
        forward_query BOOLEAN NOT NULL DEFAULT TRUE,
        CONSTRAINT unique_short_code_plus_domain UNIQUE (short_code, domain_id)
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS unique_short_code_default_domain ON short_urls (short_code) WHERE domain_id IS NULL",
    "CREATE INDEX IF NOT EXISTS IDX_long_url_hash ON short_urls (long_url_hash)",
    "CREATE TABLE IF NOT EXISTS tags (
        id BIGSERIAL PRIMARY KEY,
        name VARCHAR(255) NOT NULL,
        CONSTRAINT UQ_tags_name UNIQUE (name)
    )",
    "CREATE TABLE IF NOT EXISTS short_urls_in_tags (
        short_url_id BIGINT NOT NULL REFERENCES short_urls(id) ON DELETE CASCADE,
        tag_id BIGINT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
        PRIMARY KEY (short_url_id, tag_id)
    )",
    "CREATE TABLE IF NOT EXISTS visit_locations (
        id BIGSERIAL PRIMARY KEY,
        country_code VARCHAR(255) NULL,
        country_name VARCHAR(255) NULL,
        region_name VARCHAR(255) NULL,
        city_name VARCHAR(255) NULL,
        timezone VARCHAR(255) NULL,
        lat DOUBLE PRECISION NOT NULL,
        lon DOUBLE PRECISION NOT NULL,
        is_empty BOOLEAN NOT NULL DEFAULT FALSE
    )",
    "CREATE TABLE IF NOT EXISTS visits (
        id BIGSERIAL PRIMARY KEY,
        referer VARCHAR(1024) NULL,
        date TIMESTAMP(0) NOT NULL,
        remote_addr VARCHAR(256) NULL,
        user_agent VARCHAR(512) NULL,
        short_url_id BIGINT NULL REFERENCES short_urls(id) ON DELETE CASCADE,
        visit_location_id BIGINT NULL REFERENCES visit_locations(id) ON DELETE SET NULL,
        visited_url VARCHAR(2048) NULL,
        type VARCHAR(255) NOT NULL,
        potential_bot BOOLEAN NOT NULL DEFAULT FALSE,
        redirect_url VARCHAR(2048) NULL
    )",
    "CREATE INDEX IF NOT EXISTS IDX_visits_date ON visits (date)",
    "CREATE INDEX IF NOT EXISTS visits_potential_bot_IDX ON visits (potential_bot)",
    "CREATE TABLE IF NOT EXISTS short_url_visits_counts (
        id BIGSERIAL PRIMARY KEY,
        potential_bot BOOLEAN NOT NULL DEFAULT FALSE,
        count BIGINT NOT NULL DEFAULT 1,
        slot_id INT NOT NULL,
        short_url_id BIGINT NOT NULL REFERENCES short_urls(id) ON DELETE CASCADE,
        CONSTRAINT UQ_slot_per_short_url UNIQUE (short_url_id, potential_bot, slot_id)
    )",
    "CREATE TABLE IF NOT EXISTS orphan_visits_counts (
        id BIGSERIAL PRIMARY KEY,
        potential_bot BOOLEAN NOT NULL DEFAULT FALSE,
        count BIGINT NOT NULL DEFAULT 1,
        slot_id INT NOT NULL,
        CONSTRAINT UQ_slot UNIQUE (potential_bot, slot_id)
    )",
    "CREATE TABLE IF NOT EXISTS short_url_redirect_rules (
        id BIGSERIAL PRIMARY KEY,
        priority INT NOT NULL DEFAULT 1,
        long_url TEXT NOT NULL,
        short_url_id BIGINT NOT NULL REFERENCES short_urls(id) ON DELETE CASCADE
    )",
    "CREATE TABLE IF NOT EXISTS redirect_conditions (
        id BIGSERIAL PRIMARY KEY,
        type VARCHAR(255) NOT NULL,
        match_key VARCHAR(512) NULL,
        match_value VARCHAR(512) NULL
    )",
    "CREATE TABLE IF NOT EXISTS redirect_conditions_in_short_url_redirect_rules (
        short_url_redirect_rule_id BIGINT NOT NULL REFERENCES short_url_redirect_rules(id) ON DELETE CASCADE,
        redirect_condition_id BIGINT NOT NULL REFERENCES redirect_conditions(id) ON DELETE CASCADE,
        PRIMARY KEY (short_url_redirect_rule_id, redirect_condition_id)
    )",
    "CREATE TABLE IF NOT EXISTS geolocation_db_updates (
        id BIGSERIAL PRIMARY KEY,
        date_created TIMESTAMP(0) NOT NULL,
        date_updated TIMESTAMP(0) NULL,
        status VARCHAR(128) NOT NULL,
        error VARCHAR(1024) NULL,
        reason VARCHAR(1024) NOT NULL,
        filesystem_id VARCHAR(512) NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS IDX_geolocation_date_updated ON geolocation_db_updates (date_updated)",
    "CREATE INDEX IF NOT EXISTS IDX_geolocation_status_filesystem ON geolocation_db_updates (status, filesystem_id)",
];

const MYSQL_DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS domains (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        authority VARCHAR(255) NOT NULL,
        base_url_redirect TEXT NULL,
        regular_not_found_redirect TEXT NULL,
        invalid_short_url_redirect TEXT NULL,
        UNIQUE KEY UQ_domains_authority (authority)
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS api_keys (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        `key` VARCHAR(255) NOT NULL,
        name VARCHAR(255) NULL,
        expiration_date DATETIME(0) NULL,
        enabled TINYINT(1) NOT NULL DEFAULT 1,
        UNIQUE KEY UQ_api_keys_key (`key`),
        UNIQUE KEY UQ_api_keys_name (name)
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS api_key_roles (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        role_name VARCHAR(255) NOT NULL,
        meta TEXT NOT NULL,
        api_key_id BIGINT NOT NULL,
        UNIQUE KEY UQ_role_plus_api_key (role_name, api_key_id),
        KEY IDX_api_key_roles_api_key (api_key_id),
        CONSTRAINT FK_api_key_roles_api_key FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS short_urls (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        original_url TEXT NOT NULL,
        long_url_hash BINARY(32) NOT NULL,
        short_code VARCHAR(255) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
        date_created DATETIME(0) NOT NULL,
        valid_since DATETIME(0) NULL,
        valid_until DATETIME(0) NULL,
        max_visits INT NULL,
        import_source VARCHAR(255) NULL,
        import_original_short_code VARCHAR(255) NULL,
        domain_id BIGINT NULL,
        domain_id_or_zero BIGINT GENERATED ALWAYS AS (COALESCE(domain_id, 0)) STORED,
        author_api_key_id BIGINT NULL,
        title VARCHAR(512) NULL,
        title_was_auto_resolved TINYINT(1) NOT NULL DEFAULT 0,
        crawlable TINYINT(1) NOT NULL DEFAULT 0,
        forward_query TINYINT(1) NOT NULL DEFAULT 1,
        UNIQUE KEY unique_short_code_plus_domain (short_code, domain_id),
        UNIQUE KEY unique_short_code_plus_domain_nz (short_code, domain_id_or_zero),
        KEY IDX_long_url_hash (long_url_hash),
        KEY IDX_short_urls_domain (domain_id),
        KEY IDX_short_urls_author (author_api_key_id),
        CONSTRAINT FK_short_urls_domain FOREIGN KEY (domain_id) REFERENCES domains(id) ON DELETE RESTRICT,
        CONSTRAINT FK_short_urls_author FOREIGN KEY (author_api_key_id) REFERENCES api_keys(id) ON DELETE SET NULL
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS tags (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        name VARCHAR(255) NOT NULL,
        UNIQUE KEY UQ_tags_name (name)
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS short_urls_in_tags (
        short_url_id BIGINT NOT NULL,
        tag_id BIGINT NOT NULL,
        PRIMARY KEY (short_url_id, tag_id),
        KEY IDX_short_urls_in_tags_tag (tag_id),
        CONSTRAINT FK_short_urls_in_tags_short_url FOREIGN KEY (short_url_id) REFERENCES short_urls(id) ON DELETE CASCADE,
        CONSTRAINT FK_short_urls_in_tags_tag FOREIGN KEY (tag_id) REFERENCES tags(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS visit_locations (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        country_code VARCHAR(255) NULL,
        country_name VARCHAR(255) NULL,
        region_name VARCHAR(255) NULL,
        city_name VARCHAR(255) NULL,
        timezone VARCHAR(255) NULL,
        lat DOUBLE NOT NULL,
        lon DOUBLE NOT NULL,
        is_empty TINYINT(1) NOT NULL DEFAULT 0
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS visits (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        referer VARCHAR(1024) NULL,
        date DATETIME(0) NOT NULL,
        remote_addr VARCHAR(256) NULL,
        user_agent VARCHAR(512) NULL,
        short_url_id BIGINT NULL,
        visit_location_id BIGINT NULL,
        visited_url VARCHAR(2048) NULL,
        type VARCHAR(255) NOT NULL,
        potential_bot TINYINT(1) NOT NULL DEFAULT 0,
        redirect_url VARCHAR(2048) NULL,
        KEY IDX_visits_date (date),
        KEY visits_potential_bot_IDX (potential_bot),
        KEY IDX_visits_short_url (short_url_id),
        KEY IDX_visits_location (visit_location_id),
        CONSTRAINT FK_visits_short_url FOREIGN KEY (short_url_id) REFERENCES short_urls(id) ON DELETE CASCADE,
        CONSTRAINT FK_visits_location FOREIGN KEY (visit_location_id) REFERENCES visit_locations(id) ON DELETE SET NULL
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS short_url_visits_counts (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        potential_bot TINYINT(1) NOT NULL DEFAULT 0,
        count BIGINT NOT NULL DEFAULT 1,
        slot_id INT NOT NULL,
        short_url_id BIGINT NOT NULL,
        UNIQUE KEY UQ_slot_per_short_url (short_url_id, potential_bot, slot_id),
        CONSTRAINT FK_suvc_short_url FOREIGN KEY (short_url_id) REFERENCES short_urls(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS orphan_visits_counts (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        potential_bot TINYINT(1) NOT NULL DEFAULT 0,
        count BIGINT NOT NULL DEFAULT 1,
        slot_id INT NOT NULL,
        UNIQUE KEY UQ_slot (potential_bot, slot_id)
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS short_url_redirect_rules (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        priority INT NOT NULL DEFAULT 1,
        long_url TEXT NOT NULL,
        short_url_id BIGINT NOT NULL,
        KEY IDX_redirect_rules_short_url (short_url_id),
        CONSTRAINT FK_redirect_rules_short_url FOREIGN KEY (short_url_id) REFERENCES short_urls(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS redirect_conditions (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        type VARCHAR(255) NOT NULL,
        match_key VARCHAR(512) NULL,
        match_value VARCHAR(512) NULL
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS redirect_conditions_in_short_url_redirect_rules (
        short_url_redirect_rule_id BIGINT NOT NULL,
        redirect_condition_id BIGINT NOT NULL,
        PRIMARY KEY (short_url_redirect_rule_id, redirect_condition_id),
        KEY IDX_rc_rule_cond (redirect_condition_id),
        CONSTRAINT FK_rc_rule FOREIGN KEY (short_url_redirect_rule_id) REFERENCES short_url_redirect_rules(id) ON DELETE CASCADE,
        CONSTRAINT FK_rc_cond FOREIGN KEY (redirect_condition_id) REFERENCES redirect_conditions(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
    "CREATE TABLE IF NOT EXISTS geolocation_db_updates (
        id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
        date_created DATETIME(0) NOT NULL,
        date_updated DATETIME(0) NULL,
        status VARCHAR(128) NOT NULL,
        error VARCHAR(1024) NULL,
        reason VARCHAR(1024) NOT NULL,
        filesystem_id VARCHAR(512) NOT NULL,
        KEY IDX_geolocation_date_updated (date_updated),
        KEY IDX_geolocation_status_filesystem (status, filesystem_id)
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci",
];

const MSSQL_DDL: &[&str] = &[
    "IF OBJECT_ID(N'dbo.domains', N'U') IS NULL
    CREATE TABLE domains (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        authority NVARCHAR(255) NOT NULL,
        base_url_redirect NVARCHAR(MAX) NULL,
        regular_not_found_redirect NVARCHAR(MAX) NULL,
        invalid_short_url_redirect NVARCHAR(MAX) NULL,
        CONSTRAINT UQ_domains_authority UNIQUE (authority)
    )",
    "IF OBJECT_ID(N'dbo.api_keys', N'U') IS NULL
    CREATE TABLE api_keys (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        [key] NVARCHAR(255) NOT NULL,
        [name] NVARCHAR(255) NULL,
        expiration_date DATETIME2(0) NULL,
        enabled BIT NOT NULL DEFAULT 1,
        CONSTRAINT UQ_api_keys_key UNIQUE ([key])
    )",
    "IF NOT EXISTS (SELECT 1 FROM sys.indexes WHERE name = N'UQ_api_keys_name' AND object_id = OBJECT_ID(N'dbo.api_keys'))
    CREATE UNIQUE INDEX UQ_api_keys_name ON api_keys ([name]) WHERE [name] IS NOT NULL",
    "IF OBJECT_ID(N'dbo.api_key_roles', N'U') IS NULL
    CREATE TABLE api_key_roles (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        role_name NVARCHAR(255) NOT NULL,
        meta NVARCHAR(MAX) NOT NULL,
        api_key_id BIGINT NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
        CONSTRAINT UQ_role_plus_api_key UNIQUE (role_name, api_key_id)
    )",
    "IF OBJECT_ID(N'dbo.short_urls', N'U') IS NULL
    CREATE TABLE short_urls (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        original_url NVARCHAR(MAX) NOT NULL,
        long_url_hash VARBINARY(32) NOT NULL,
        short_code NVARCHAR(255) COLLATE Latin1_General_CS_AS NOT NULL,
        date_created DATETIME2(0) NOT NULL,
        valid_since DATETIME2(0) NULL,
        valid_until DATETIME2(0) NULL,
        max_visits INT NULL,
        import_source NVARCHAR(255) NULL,
        import_original_short_code NVARCHAR(255) NULL,
        domain_id BIGINT NULL REFERENCES domains(id) ON DELETE NO ACTION,
        author_api_key_id BIGINT NULL REFERENCES api_keys(id) ON DELETE SET NULL,
        title NVARCHAR(MAX) NULL,
        title_was_auto_resolved BIT NOT NULL DEFAULT 0,
        crawlable BIT NOT NULL DEFAULT 0,
        forward_query BIT NOT NULL DEFAULT 1,
        CONSTRAINT unique_short_code_plus_domain UNIQUE (short_code, domain_id)
    )",
    "IF NOT EXISTS (SELECT 1 FROM sys.indexes WHERE name = N'IDX_long_url_hash' AND object_id = OBJECT_ID(N'dbo.short_urls'))
    CREATE INDEX IDX_long_url_hash ON short_urls (long_url_hash)",
    "IF OBJECT_ID(N'dbo.tags', N'U') IS NULL
    CREATE TABLE tags (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        [name] NVARCHAR(255) NOT NULL,
        CONSTRAINT UQ_tags_name UNIQUE ([name])
    )",
    "IF OBJECT_ID(N'dbo.short_urls_in_tags', N'U') IS NULL
    CREATE TABLE short_urls_in_tags (
        short_url_id BIGINT NOT NULL REFERENCES short_urls(id) ON DELETE CASCADE,
        tag_id BIGINT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
        PRIMARY KEY (short_url_id, tag_id)
    )",
    "IF OBJECT_ID(N'dbo.visit_locations', N'U') IS NULL
    CREATE TABLE visit_locations (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        country_code NVARCHAR(255) NULL,
        country_name NVARCHAR(255) NULL,
        region_name NVARCHAR(255) NULL,
        city_name NVARCHAR(255) NULL,
        timezone NVARCHAR(255) NULL,
        lat FLOAT NOT NULL,
        lon FLOAT NOT NULL,
        is_empty BIT NOT NULL DEFAULT 0
    )",
    "IF OBJECT_ID(N'dbo.visits', N'U') IS NULL
    CREATE TABLE visits (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        referer NVARCHAR(MAX) NULL,
        [date] DATETIME2(0) NOT NULL,
        remote_addr NVARCHAR(256) NULL,
        user_agent NVARCHAR(MAX) NULL,
        short_url_id BIGINT NULL REFERENCES short_urls(id) ON DELETE CASCADE,
        visit_location_id BIGINT NULL REFERENCES visit_locations(id) ON DELETE SET NULL,
        visited_url NVARCHAR(MAX) NULL,
        [type] NVARCHAR(255) NOT NULL,
        potential_bot BIT NOT NULL DEFAULT 0,
        redirect_url NVARCHAR(MAX) NULL
    )",
    "IF NOT EXISTS (SELECT 1 FROM sys.indexes WHERE name = N'IDX_visits_date' AND object_id = OBJECT_ID(N'dbo.visits'))
    CREATE INDEX IDX_visits_date ON visits ([date])",
    "IF NOT EXISTS (SELECT 1 FROM sys.indexes WHERE name = N'visits_potential_bot_IDX' AND object_id = OBJECT_ID(N'dbo.visits'))
    CREATE INDEX visits_potential_bot_IDX ON visits (potential_bot)",
    "IF OBJECT_ID(N'dbo.short_url_visits_counts', N'U') IS NULL
    CREATE TABLE short_url_visits_counts (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        potential_bot BIT NOT NULL DEFAULT 0,
        [count] BIGINT NOT NULL DEFAULT 1,
        slot_id INT NOT NULL,
        short_url_id BIGINT NOT NULL REFERENCES short_urls(id) ON DELETE CASCADE,
        CONSTRAINT UQ_slot_per_short_url UNIQUE (short_url_id, potential_bot, slot_id)
    )",
    "IF OBJECT_ID(N'dbo.orphan_visits_counts', N'U') IS NULL
    CREATE TABLE orphan_visits_counts (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        potential_bot BIT NOT NULL DEFAULT 0,
        [count] BIGINT NOT NULL DEFAULT 1,
        slot_id INT NOT NULL,
        CONSTRAINT UQ_slot UNIQUE (potential_bot, slot_id)
    )",
    "IF OBJECT_ID(N'dbo.short_url_redirect_rules', N'U') IS NULL
    CREATE TABLE short_url_redirect_rules (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        priority INT NOT NULL DEFAULT 1,
        long_url NVARCHAR(MAX) NOT NULL,
        short_url_id BIGINT NOT NULL REFERENCES short_urls(id) ON DELETE CASCADE
    )",
    "IF OBJECT_ID(N'dbo.redirect_conditions', N'U') IS NULL
    CREATE TABLE redirect_conditions (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        [type] NVARCHAR(255) NOT NULL,
        match_key NVARCHAR(512) NULL,
        match_value NVARCHAR(512) NULL
    )",
    "IF OBJECT_ID(N'dbo.redirect_conditions_in_short_url_redirect_rules', N'U') IS NULL
    CREATE TABLE redirect_conditions_in_short_url_redirect_rules (
        short_url_redirect_rule_id BIGINT NOT NULL REFERENCES short_url_redirect_rules(id) ON DELETE CASCADE,
        redirect_condition_id BIGINT NOT NULL REFERENCES redirect_conditions(id) ON DELETE CASCADE,
        PRIMARY KEY (short_url_redirect_rule_id, redirect_condition_id)
    )",
    "IF OBJECT_ID(N'dbo.geolocation_db_updates', N'U') IS NULL
    CREATE TABLE geolocation_db_updates (
        id BIGINT IDENTITY(1,1) PRIMARY KEY,
        date_created DATETIME2(0) NOT NULL,
        date_updated DATETIME2(0) NULL,
        status NVARCHAR(128) NOT NULL,
        error NVARCHAR(MAX) NULL,
        reason NVARCHAR(MAX) NOT NULL,
        filesystem_id NVARCHAR(512) NOT NULL
    )",
    "IF NOT EXISTS (SELECT 1 FROM sys.indexes WHERE name = N'IDX_geolocation_date_updated' AND object_id = OBJECT_ID(N'dbo.geolocation_db_updates'))
    CREATE INDEX IDX_geolocation_date_updated ON geolocation_db_updates (date_updated)",
    "IF NOT EXISTS (SELECT 1 FROM sys.indexes WHERE name = N'IDX_geolocation_status_filesystem' AND object_id = OBJECT_ID(N'dbo.geolocation_db_updates'))
    CREATE INDEX IDX_geolocation_status_filesystem ON geolocation_db_updates (status, filesystem_id)",
];

const MSSQL_0002_DDL: &[&str] = &[
    "ALTER TABLE short_urls ALTER COLUMN title NVARCHAR(MAX) NULL",
    "ALTER TABLE visits ALTER COLUMN referer NVARCHAR(MAX) NULL",
    "ALTER TABLE visits ALTER COLUMN user_agent NVARCHAR(MAX) NULL",
    "ALTER TABLE visits ALTER COLUMN visited_url NVARCHAR(MAX) NULL",
    "ALTER TABLE visits ALTER COLUMN redirect_url NVARCHAR(MAX) NULL",
    "ALTER TABLE geolocation_db_updates ALTER COLUMN error NVARCHAR(MAX) NULL",
    "ALTER TABLE geolocation_db_updates ALTER COLUMN reason NVARCHAR(MAX) NOT NULL",
];
