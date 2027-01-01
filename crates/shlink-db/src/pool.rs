use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::Duration;

use bb8::{ManageConnection, Pool};
use shlink_core::config::{DbConfig, DbDriver};
use sqlx::Connection as SqlxConnection;
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlPoolOptions, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions, PgSslMode};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{MySqlPool, PgPool, SqlitePool};
use tiberius::{AuthMethod, Client, Config as TiberiusConfig, EncryptionLevel};
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::error::{DbError, DbResult};

static SQLITE_WRITE_LOCKS: OnceLock<StdMutex<HashMap<String, Weak<AsyncMutex<()>>>>> =
    OnceLock::new();

/// Return the async write-serialization mutex for a SQLite database pool so concurrent write
/// transactions never deadlock upgrading `SHARED -> RESERVED` locks.
#[must_use]
pub fn sqlite_write_mutex(pool: &SqlitePool) -> Arc<AsyncMutex<()>> {
    let key = pool.connect_options().get_filename().to_string_lossy().into_owned();
    let map_mutex = SQLITE_WRITE_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut map = map_mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    let created = Arc::new(AsyncMutex::new(()));
    map.insert(key, Arc::downgrade(&created));
    created
}

/// Wrapper around `tiberius::Client` tracking uncommitted transaction state for `bb8` health checks.
pub struct MssqlConn {
    pub client: Client<Compat<TcpStream>>,
    pub dirty_tx: bool,
}

impl Deref for MssqlConn {
    type Target = Client<Compat<TcpStream>>;

    fn deref(&self) -> &Self::Target {
        &self.client
    }
}

impl DerefMut for MssqlConn {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.client
    }
}

/// Custom bb8 connection manager for MSSQL via `tiberius`.
#[derive(Debug, Clone)]
pub struct MssqlConnectionManager {
    config: TiberiusConfig,
}

impl MssqlConnectionManager {
    #[must_use]
    pub fn from_db_config(cfg: &DbConfig) -> Self {
        Self::from_db_config_with_database(cfg, &cfg.name)
    }

    #[must_use]
    pub fn from_db_config_with_database(cfg: &DbConfig, database: &str) -> Self {
        let mut tcfg = TiberiusConfig::new();
        tcfg.host(&cfg.host);
        if let Some(port) = cfg.port {
            tcfg.port(port);
        }
        tcfg.database(database);
        tcfg.authentication(AuthMethod::sql_server(&cfg.user, &cfg.password));
        if cfg.use_encryption {
            tcfg.encryption(EncryptionLevel::Required);
            if let Some(ca) = &cfg.tls_ca {
                tcfg.trust_cert_ca(ca);
            }
        } else {
            tcfg.encryption(EncryptionLevel::NotSupported);
        }
        if !cfg.use_encryption {
            tcfg.trust_cert();
        }
        Self { config: tcfg }
    }

    pub async fn connect_raw(
        cfg: &DbConfig,
        database: &str,
    ) -> DbResult<Client<Compat<TcpStream>>> {
        let mgr = Self::from_db_config_with_database(cfg, database);
        let tcp = TcpStream::connect(mgr.config.get_addr()).await?;
        tcp.set_nodelay(true)?;
        let client = Client::connect(mgr.config, tcp.compat_write()).await?;
        Ok(client)
    }
}

impl ManageConnection for MssqlConnectionManager {
    type Connection = MssqlConn;
    type Error = DbError;

    async fn connect(&self) -> Result<Self::Connection, Self::Error> {
        let tcp = TcpStream::connect(self.config.get_addr()).await?;
        tcp.set_nodelay(true)?;
        let client = Client::connect(self.config.clone(), tcp.compat_write()).await?;
        Ok(MssqlConn { client, dirty_tx: false })
    }

    async fn is_valid(&self, conn: &mut Self::Connection) -> Result<(), Self::Error> {
        conn.client
            .simple_query("IF @@TRANCOUNT > 0 ROLLBACK TRAN; SELECT 1")
            .await?
            .into_results()
            .await?;
        conn.dirty_tx = false;
        Ok(())
    }

    fn has_broken(&self, conn: &mut Self::Connection) -> bool {
        conn.dirty_tx
    }
}

/// Unified database connection pool across all 5 Shlink-supported engines.
#[derive(Clone)]
pub enum DatabasePool {
    Sqlite(SqlitePool),
    Postgres(PgPool),
    Mysql(MySqlPool),
    Maria(MySqlPool),
    Mssql(Pool<MssqlConnectionManager>),
}

impl DatabasePool {
    pub async fn connect(cfg: &DbConfig) -> DbResult<Self> {
        match cfg.driver {
            DbDriver::Sqlite => {
                ensure_sqlite_parent_dir(&cfg.name)?;
                let is_memory = cfg.name == ":memory:";
                let mut opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", cfg.name))?
                    .create_if_missing(true)
                    .foreign_keys(true);
                if is_memory {
                    opts = opts.busy_timeout(Duration::from_secs(5));
                } else {
                    opts = opts
                        .journal_mode(SqliteJournalMode::Wal)
                        .synchronous(SqliteSynchronous::Normal)
                        .busy_timeout(Duration::from_secs(15))
                        .pragma("temp_store", "MEMORY")
                        .pragma("cache_size", "-16384")
                        .pragma("mmap_size", "134217728")
                        .pragma("journal_size_limit", "67108864");
                }
                let max_conns = if is_memory { 1 } else { 5 };
                let pool =
                    SqlitePoolOptions::new().max_connections(max_conns).connect_with(opts).await?;
                Ok(Self::Sqlite(pool))
            }
            DbDriver::Postgres => {
                let opts = build_pg_connect_options(cfg, Some(&cfg.name));
                let pool = PgPoolOptions::new().max_connections(16).connect_with(opts).await?;
                Ok(Self::Postgres(pool))
            }
            DbDriver::Mysql | DbDriver::Maria => {
                let opts = build_mysql_connect_options(cfg, Some(&cfg.name));
                let pool = MySqlPoolOptions::new().max_connections(16).connect_with(opts).await?;
                if cfg.driver == DbDriver::Maria {
                    Ok(Self::Maria(pool))
                } else {
                    Ok(Self::Mysql(pool))
                }
            }
            DbDriver::Mssql => {
                let manager = MssqlConnectionManager::from_db_config(cfg);
                let pool = Pool::builder()
                    .max_size(16)
                    .build(manager)
                    .await
                    .map_err(|e| DbError::Pool(e.to_string()))?;
                Ok(Self::Mssql(pool))
            }
        }
    }

    /// Create the configured database if it does not already exist (used by `db:create`).
    pub async fn create_database(cfg: &DbConfig) -> DbResult<()> {
        match cfg.driver {
            DbDriver::Sqlite => {
                ensure_sqlite_parent_dir(&cfg.name)?;
                if cfg.name != ":memory:" {
                    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", cfg.name))?
                        .create_if_missing(true)
                        .foreign_keys(true)
                        .busy_timeout(Duration::from_secs(10));
                    let pool =
                        SqlitePoolOptions::new().max_connections(1).connect_with(opts).await?;
                    pool.close().await;
                }
                Ok(())
            }
            DbDriver::Postgres => {
                let opts = build_pg_connect_options(cfg, Some("postgres"));
                let mut conn = PgConnection::connect_with(&opts).await?;
                let exists: Option<i32> =
                    sqlx::query_scalar("SELECT 1 FROM pg_database WHERE datname = $1")
                        .bind(&cfg.name)
                        .fetch_optional(&mut conn)
                        .await?;
                if exists.is_none() {
                    let ident = quote_pg_ident(&cfg.name);
                    sqlx::query(&format!("CREATE DATABASE {ident}")).execute(&mut conn).await?;
                }
                conn.close().await?;
                Ok(())
            }
            DbDriver::Mysql | DbDriver::Maria => {
                let opts = build_mysql_connect_options(cfg, None);
                let mut conn = MySqlConnection::connect_with(&opts).await?;
                let ident = quote_mysql_ident(&cfg.name);
                sqlx::query(&format!(
                    "CREATE DATABASE IF NOT EXISTS {ident} CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci"
                ))
                .execute(&mut conn)
                .await?;
                conn.close().await?;
                Ok(())
            }
            DbDriver::Mssql => {
                let mut conn = MssqlConnectionManager::connect_raw(cfg, "master").await?;
                let ident = quote_mssql_ident(&cfg.name);
                let sql = format!("IF DB_ID(@P1) IS NULL CREATE DATABASE {ident}");
                let mut q = tiberius::Query::new(sql);
                q.bind(&cfg.name);
                q.execute(&mut conn).await?;
                Ok(())
            }
        }
    }

    #[must_use]
    pub const fn driver(&self) -> DbDriver {
        match self {
            Self::Sqlite(_) => DbDriver::Sqlite,
            Self::Postgres(_) => DbDriver::Postgres,
            Self::Mysql(_) => DbDriver::Mysql,
            Self::Maria(_) => DbDriver::Maria,
            Self::Mssql(_) => DbDriver::Mssql,
        }
    }

    /// Execute a lightweight connectivity check against the active database engine.
    pub async fn ping(&self) -> DbResult<()> {
        match self {
            Self::Sqlite(pool) => {
                sqlx::query("SELECT 1").execute(pool).await?;
            }
            Self::Postgres(pool) => {
                sqlx::query("SELECT 1").execute(pool).await?;
            }
            Self::Mysql(pool) | Self::Maria(pool) => {
                sqlx::query("SELECT 1").execute(pool).await?;
            }
            Self::Mssql(pool) => {
                let mut conn = pool.get().await.map_err(|e| DbError::Pool(e.to_string()))?;
                conn.simple_query("SELECT 1").await?.into_results().await?;
            }
        }
        Ok(())
    }

    /// Gracefully checkpoint (for SQLite WAL) and close the underlying connection pool.
    pub async fn close(&self) {
        match self {
            Self::Sqlite(pool) => {
                if let Ok(mut conn) = pool.acquire().await {
                    let _ =
                        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&mut *conn).await;
                    let _ = sqlx::query("PRAGMA optimize").execute(&mut *conn).await;
                }
                pool.close().await;
            }
            Self::Postgres(pool) => pool.close().await,
            Self::Mysql(pool) | Self::Maria(pool) => pool.close().await,
            Self::Mssql(_) => {}
        }
    }
}

fn ensure_sqlite_parent_dir(db_name: &str) -> DbResult<()> {
    if db_name != ":memory:"
        && let Some(parent) = Path::new(db_name).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn build_pg_connect_options(cfg: &DbConfig, database: Option<&str>) -> PgConnectOptions {
    let mut opts = PgConnectOptions::new()
        .username(&cfg.user)
        .password(&cfg.password)
        .ssl_mode(if cfg.use_encryption { PgSslMode::VerifyFull } else { PgSslMode::Prefer });
    if cfg.use_encryption
        && let Some(ca) = &cfg.tls_ca
    {
        opts = opts.ssl_root_cert(ca);
    }
    if let Some(db) = database {
        opts = opts.database(db);
    }
    if let Some(sock) = cfg.unix_socket.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        opts = opts.socket(sock);
    } else {
        opts = opts.host(&cfg.host);
        if let Some(port) = cfg.port {
            opts = opts.port(port);
        }
    }
    opts
}

fn build_mysql_connect_options(cfg: &DbConfig, database: Option<&str>) -> MySqlConnectOptions {
    let mut opts = MySqlConnectOptions::new().username(&cfg.user).password(&cfg.password).ssl_mode(
        if cfg.use_encryption { MySqlSslMode::VerifyIdentity } else { MySqlSslMode::Preferred },
    );
    if cfg.use_encryption
        && let Some(ca) = &cfg.tls_ca
    {
        opts = opts.ssl_ca(ca);
    }
    if let Some(db) = database {
        opts = opts.database(db);
    }
    if let Some(sock) = cfg.unix_socket.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        opts = opts.socket(sock);
    } else {
        opts = opts.host(&cfg.host);
        if let Some(port) = cfg.port {
            opts = opts.port(port);
        }
    }
    opts
}

fn quote_pg_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn quote_mysql_ident(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

fn quote_mssql_ident(ident: &str) -> String {
    format!("[{}]", ident.replace(']', "]]"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sqlite_in_memory_connect_and_ping() {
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
        assert_eq!(pool.driver(), DbDriver::Sqlite);
        pool.ping().await.expect("ping sqlite");
    }

    #[tokio::test]
    async fn sqlite_create_database_creates_parent_dirs_and_file() {
        let dir = std::env::temp_dir().join(format!("shlink_db_create_{}", rand::random::<u64>()));
        let db_file = dir.join("nested").join("shlink.sqlite");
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

        DatabasePool::create_database(&cfg).await.expect("create sqlite database");
        assert!(db_file.exists());

        // Idempotent second call
        DatabasePool::create_database(&cfg).await.expect("create sqlite database idempotent");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
