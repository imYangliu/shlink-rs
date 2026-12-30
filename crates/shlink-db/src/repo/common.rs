use chrono::{DateTime, Utc};
use sea_query::{
    Alias, DeleteStatement, Expr, InsertStatement, SelectStatement, SimpleExpr, UpdateStatement,
};
use shlink_core::{ApiKey, DbDriver};
use sqlx::Row as SqlxRow;
use sqlx::mysql::MySqlRow;
use sqlx::postgres::PgRow;
use sqlx::sqlite::SqliteRow;
use tiberius::Row as TiberiusRow;
use tokio::net::TcpStream;
use tokio_util::compat::Compat;

use crate::dialect::{
    DbRowAccess, MssqlParam, bind_mysql, bind_pg, bind_sqlite, build_delete, build_insert,
    build_select, build_update, mssql_execute, mssql_fetch_all, mssql_fetch_optional,
};
use crate::error::{DbError, DbResult};
use crate::pool::{DatabasePool, MssqlConnectionManager, sqlite_write_mutex};

/// Owned database row across all 5 supported engines.
pub enum OwnedRow {
    Sqlite(SqliteRow),
    Postgres(PgRow),
    Mysql(MySqlRow),
    Mssql(TiberiusRow),
}

impl DbRowAccess for OwnedRow {
    fn get_i64(&self, col: &str) -> DbResult<i64> {
        match self {
            Self::Sqlite(r) => r.get_i64(col),
            Self::Postgres(r) => r.get_i64(col),
            Self::Mysql(r) => r.get_i64(col),
            Self::Mssql(r) => r.get_i64(col),
        }
    }

    fn get_opt_i64(&self, col: &str) -> DbResult<Option<i64>> {
        match self {
            Self::Sqlite(r) => r.get_opt_i64(col),
            Self::Postgres(r) => r.get_opt_i64(col),
            Self::Mysql(r) => r.get_opt_i64(col),
            Self::Mssql(r) => r.get_opt_i64(col),
        }
    }

    fn get_i32(&self, col: &str) -> DbResult<i32> {
        match self {
            Self::Sqlite(r) => r.get_i32(col),
            Self::Postgres(r) => r.get_i32(col),
            Self::Mysql(r) => r.get_i32(col),
            Self::Mssql(r) => r.get_i32(col),
        }
    }

    fn get_opt_i32(&self, col: &str) -> DbResult<Option<i32>> {
        match self {
            Self::Sqlite(r) => r.get_opt_i32(col),
            Self::Postgres(r) => r.get_opt_i32(col),
            Self::Mysql(r) => r.get_opt_i32(col),
            Self::Mssql(r) => r.get_opt_i32(col),
        }
    }

    fn get_bool(&self, col: &str) -> DbResult<bool> {
        match self {
            Self::Sqlite(r) => r.get_bool(col),
            Self::Postgres(r) => r.get_bool(col),
            Self::Mysql(r) => r.get_bool(col),
            Self::Mssql(r) => r.get_bool(col),
        }
    }

    fn get_string(&self, col: &str) -> DbResult<String> {
        match self {
            Self::Sqlite(r) => r.get_string(col),
            Self::Postgres(r) => r.get_string(col),
            Self::Mysql(r) => r.get_string(col),
            Self::Mssql(r) => r.get_string(col),
        }
    }

    fn get_opt_string(&self, col: &str) -> DbResult<Option<String>> {
        match self {
            Self::Sqlite(r) => r.get_opt_string(col),
            Self::Postgres(r) => r.get_opt_string(col),
            Self::Mysql(r) => r.get_opt_string(col),
            Self::Mssql(r) => r.get_opt_string(col),
        }
    }

    fn get_f64(&self, col: &str) -> DbResult<f64> {
        match self {
            Self::Sqlite(r) => r.get_f64(col),
            Self::Postgres(r) => r.get_f64(col),
            Self::Mysql(r) => r.get_f64(col),
            Self::Mssql(r) => r.get_f64(col),
        }
    }

    fn get_bytes(&self, col: &str) -> DbResult<Vec<u8>> {
        match self {
            Self::Sqlite(r) => r.get_bytes(col),
            Self::Postgres(r) => r.get_bytes(col),
            Self::Mysql(r) => r.get_bytes(col),
            Self::Mssql(r) => r.get_bytes(col),
        }
    }

    fn get_dt(&self, col: &str) -> DbResult<DateTime<Utc>> {
        match self {
            Self::Sqlite(r) => r.get_dt(col),
            Self::Postgres(r) => r.get_dt(col),
            Self::Mysql(r) => r.get_dt(col),
            Self::Mssql(r) => r.get_dt(col),
        }
    }

    fn get_opt_dt(&self, col: &str) -> DbResult<Option<DateTime<Utc>>> {
        match self {
            Self::Sqlite(r) => r.get_opt_dt(col),
            Self::Postgres(r) => r.get_opt_dt(col),
            Self::Mysql(r) => r.get_opt_dt(col),
            Self::Mssql(r) => r.get_opt_dt(col),
        }
    }
}

/// Unified database transaction across all 5 engines.
pub enum DbTx<'a> {
    Sqlite {
        tx: sqlx::Transaction<'a, sqlx::Sqlite>,
        _write_guard: tokio::sync::OwnedMutexGuard<()>,
    },
    Postgres(sqlx::Transaction<'a, sqlx::Postgres>),
    Mysql(sqlx::Transaction<'a, sqlx::MySql>),
    Mssql(Box<bb8::PooledConnection<'a, MssqlConnectionManager>>),
}

impl DbTx<'_> {
    #[must_use]
    pub const fn driver(&self) -> DbDriver {
        match self {
            Self::Sqlite { .. } => DbDriver::Sqlite,
            Self::Postgres(_) => DbDriver::Postgres,
            Self::Mysql(_) => DbDriver::Mysql,
            Self::Mssql(_) => DbDriver::Mssql,
        }
    }

    pub async fn commit(self) -> DbResult<()> {
        match self {
            Self::Sqlite { tx, _write_guard: write_guard } => {
                tx.commit().await?;
                drop(write_guard);
            }
            Self::Postgres(tx) => tx.commit().await?,
            Self::Mysql(tx) => tx.commit().await?,
            Self::Mssql(mut conn) => {
                conn.client.simple_query("COMMIT TRAN").await?.into_results().await?;
                conn.dirty_tx = false;
            }
        }
        Ok(())
    }

    pub async fn rollback(self) -> DbResult<()> {
        match self {
            Self::Sqlite { tx, _write_guard: write_guard } => {
                tx.rollback().await?;
                drop(write_guard);
            }
            Self::Postgres(tx) => tx.rollback().await?,
            Self::Mysql(tx) => tx.rollback().await?,
            Self::Mssql(mut conn) => {
                conn.client
                    .simple_query("IF @@TRANCOUNT > 0 ROLLBACK TRAN")
                    .await?
                    .into_results()
                    .await?;
                conn.dirty_tx = false;
            }
        }
        Ok(())
    }

    pub async fn select_all(
        &mut self,
        sea: &SelectStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<Vec<OwnedRow>> {
        match self {
            Self::Sqlite { tx, .. } => {
                let (sql, vals) = build_select(DbDriver::Sqlite, sea);
                let rows = bind_sqlite(sqlx::query(&sql), &vals).fetch_all(&mut **tx).await?;
                Ok(rows.into_iter().map(OwnedRow::Sqlite).collect())
            }
            Self::Postgres(tx) => {
                let (sql, vals) = build_select(DbDriver::Postgres, sea);
                let rows = bind_pg(sqlx::query(&sql), &vals).fetch_all(&mut **tx).await?;
                Ok(rows.into_iter().map(OwnedRow::Postgres).collect())
            }
            Self::Mysql(tx) => {
                let (sql, vals) = build_select(DbDriver::Mysql, sea);
                let rows = bind_mysql(sqlx::query(&sql), &vals).fetch_all(&mut **tx).await?;
                Ok(rows.into_iter().map(OwnedRow::Mysql).collect())
            }
            Self::Mssql(conn) => {
                let rows = mssql_fetch_all(conn, mssql_sql, mssql_params).await?;
                Ok(rows.into_iter().map(OwnedRow::Mssql).collect())
            }
        }
    }

    pub async fn select_optional(
        &mut self,
        sea: &SelectStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<Option<OwnedRow>> {
        let mut rows = self.select_all(sea, mssql_sql, mssql_params).await?;
        if rows.is_empty() { Ok(None) } else { Ok(Some(rows.swap_remove(0))) }
    }

    pub async fn insert_returning_id(
        &mut self,
        sea: &InsertStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<i64> {
        match self {
            Self::Sqlite { tx, .. } => {
                let mut stmt = sea.clone();
                stmt.returning_col(Alias::new("id"));
                let (sql, vals) = build_insert(DbDriver::Sqlite, &stmt);
                let row = bind_sqlite(sqlx::query(&sql), &vals).fetch_one(&mut **tx).await?;
                Ok(row.try_get::<i64, _>(0)?)
            }
            Self::Postgres(tx) => {
                let mut stmt = sea.clone();
                stmt.returning_col(Alias::new("id"));
                let (sql, vals) = build_insert(DbDriver::Postgres, &stmt);
                let row = bind_pg(sqlx::query(&sql), &vals).fetch_one(&mut **tx).await?;
                Ok(row.try_get::<i64, _>(0)?)
            }
            Self::Mysql(tx) => {
                let (sql, vals) = build_insert(DbDriver::Mysql, sea);
                let res = bind_mysql(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(i64::try_from(res.last_insert_id()).unwrap_or(0))
            }
            Self::Mssql(conn) => {
                let row = mssql_fetch_optional(conn, mssql_sql, mssql_params)
                    .await?
                    .ok_or_else(|| DbError::Pool("MSSQL INSERT OUTPUT returned no row".into()))?;
                row.get_i64("id")
            }
        }
    }

    pub async fn insert(
        &mut self,
        sea: &InsertStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<u64> {
        match self {
            Self::Sqlite { tx, .. } => {
                let (sql, vals) = build_insert(DbDriver::Sqlite, sea);
                let res = bind_sqlite(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(res.rows_affected())
            }
            Self::Postgres(tx) => {
                let (sql, vals) = build_insert(DbDriver::Postgres, sea);
                let res = bind_pg(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(res.rows_affected())
            }
            Self::Mysql(tx) => {
                let (sql, vals) = build_insert(DbDriver::Mysql, sea);
                let res = bind_mysql(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(res.rows_affected())
            }
            Self::Mssql(conn) => mssql_execute(conn, mssql_sql, mssql_params).await,
        }
    }

    pub async fn update(
        &mut self,
        sea: &UpdateStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<u64> {
        match self {
            Self::Sqlite { tx, .. } => {
                let (sql, vals) = build_update(DbDriver::Sqlite, sea);
                let res = bind_sqlite(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(res.rows_affected())
            }
            Self::Postgres(tx) => {
                let (sql, vals) = build_update(DbDriver::Postgres, sea);
                let res = bind_pg(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(res.rows_affected())
            }
            Self::Mysql(tx) => {
                let (sql, vals) = build_update(DbDriver::Mysql, sea);
                let res = bind_mysql(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(res.rows_affected())
            }
            Self::Mssql(conn) => mssql_execute(conn, mssql_sql, mssql_params).await,
        }
    }

    pub async fn delete(
        &mut self,
        sea: &DeleteStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<u64> {
        match self {
            Self::Sqlite { tx, .. } => {
                let (sql, vals) = build_delete(DbDriver::Sqlite, sea);
                let res = bind_sqlite(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(res.rows_affected())
            }
            Self::Postgres(tx) => {
                let (sql, vals) = build_delete(DbDriver::Postgres, sea);
                let res = bind_pg(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(res.rows_affected())
            }
            Self::Mysql(tx) => {
                let (sql, vals) = build_delete(DbDriver::Mysql, sea);
                let res = bind_mysql(sqlx::query(&sql), &vals).execute(&mut **tx).await?;
                Ok(res.rows_affected())
            }
            Self::Mssql(conn) => mssql_execute(conn, mssql_sql, mssql_params).await,
        }
    }
}

impl DatabasePool {
    pub async fn begin_tx(&self) -> DbResult<DbTx<'_>> {
        match self {
            Self::Sqlite(pool) => {
                let write_guard = sqlite_write_mutex(pool).lock_owned().await;
                let tx = pool.begin_with("BEGIN IMMEDIATE").await?;
                Ok(DbTx::Sqlite { tx, _write_guard: write_guard })
            }
            Self::Postgres(pool) => Ok(DbTx::Postgres(pool.begin().await?)),
            Self::Mysql(pool) | Self::Maria(pool) => Ok(DbTx::Mysql(pool.begin().await?)),
            Self::Mssql(pool) => {
                let mut conn = pool.get().await.map_err(|e| DbError::Pool(e.to_string()))?;
                conn.client.simple_query("BEGIN TRAN").await?.into_results().await?;
                conn.dirty_tx = true;
                Ok(DbTx::Mssql(Box::new(conn)))
            }
        }
    }

    pub async fn select_all(
        &self,
        sea: &SelectStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<Vec<OwnedRow>> {
        match self {
            Self::Sqlite(pool) => {
                let (sql, vals) = build_select(DbDriver::Sqlite, sea);
                let rows = bind_sqlite(sqlx::query(&sql), &vals).fetch_all(pool).await?;
                Ok(rows.into_iter().map(OwnedRow::Sqlite).collect())
            }
            Self::Postgres(pool) => {
                let (sql, vals) = build_select(DbDriver::Postgres, sea);
                let rows = bind_pg(sqlx::query(&sql), &vals).fetch_all(pool).await?;
                Ok(rows.into_iter().map(OwnedRow::Postgres).collect())
            }
            Self::Mysql(pool) | Self::Maria(pool) => {
                let (sql, vals) = build_select(DbDriver::Mysql, sea);
                let rows = bind_mysql(sqlx::query(&sql), &vals).fetch_all(pool).await?;
                Ok(rows.into_iter().map(OwnedRow::Mysql).collect())
            }
            Self::Mssql(pool) => {
                let mut conn = pool.get().await.map_err(|e| DbError::Pool(e.to_string()))?;
                let rows = mssql_fetch_all(&mut conn, mssql_sql, mssql_params).await?;
                Ok(rows.into_iter().map(OwnedRow::Mssql).collect())
            }
        }
    }

    pub async fn select_optional(
        &self,
        sea: &SelectStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<Option<OwnedRow>> {
        let mut rows = self.select_all(sea, mssql_sql, mssql_params).await?;
        if rows.is_empty() { Ok(None) } else { Ok(Some(rows.swap_remove(0))) }
    }

    pub async fn update_query(
        &self,
        sea: &UpdateStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<u64> {
        match self {
            Self::Sqlite(pool) => {
                let (sql, vals) = build_update(DbDriver::Sqlite, sea);
                let res = bind_sqlite(sqlx::query(&sql), &vals).execute(pool).await?;
                Ok(res.rows_affected())
            }
            Self::Postgres(pool) => {
                let (sql, vals) = build_update(DbDriver::Postgres, sea);
                let res = bind_pg(sqlx::query(&sql), &vals).execute(pool).await?;
                Ok(res.rows_affected())
            }
            Self::Mysql(pool) | Self::Maria(pool) => {
                let (sql, vals) = build_update(DbDriver::Mysql, sea);
                let res = bind_mysql(sqlx::query(&sql), &vals).execute(pool).await?;
                Ok(res.rows_affected())
            }
            Self::Mssql(pool) => {
                let mut conn = pool.get().await.map_err(|e| DbError::Pool(e.to_string()))?;
                mssql_execute(&mut conn, mssql_sql, mssql_params).await
            }
        }
    }

    pub async fn delete_query(
        &self,
        sea: &DeleteStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<u64> {
        match self {
            Self::Sqlite(pool) => {
                let (sql, vals) = build_delete(DbDriver::Sqlite, sea);
                let res = bind_sqlite(sqlx::query(&sql), &vals).execute(pool).await?;
                Ok(res.rows_affected())
            }
            Self::Postgres(pool) => {
                let (sql, vals) = build_delete(DbDriver::Postgres, sea);
                let res = bind_pg(sqlx::query(&sql), &vals).execute(pool).await?;
                Ok(res.rows_affected())
            }
            Self::Mysql(pool) | Self::Maria(pool) => {
                let (sql, vals) = build_delete(DbDriver::Mysql, sea);
                let res = bind_mysql(sqlx::query(&sql), &vals).execute(pool).await?;
                Ok(res.rows_affected())
            }
            Self::Mssql(pool) => {
                let mut conn = pool.get().await.map_err(|e| DbError::Pool(e.to_string()))?;
                mssql_execute(&mut conn, mssql_sql, mssql_params).await
            }
        }
    }

    pub async fn mssql_conn(&self) -> DbResult<bb8::PooledConnection<'_, MssqlConnectionManager>> {
        match self {
            Self::Mssql(pool) => pool.get().await.map_err(|e| DbError::Pool(e.to_string())),
            _ => Err(DbError::Config("expected MSSQL pool".into())),
        }
    }
}

/// Check if an `sqlx::Error` or `tiberius::error::Error` represents a unique constraint violation.
#[must_use]
pub fn is_unique_violation(err: &DbError) -> bool {
    match err {
        DbError::Sqlx(sqlx::Error::Database(e)) => e.is_unique_violation(),
        DbError::Tiberius(tiberius::error::Error::Server(token)) => {
            // MSSQL unique constraint / index errors: 2627, 2601
            matches!(token.code(), 2627 | 2601)
        }
        _ => false,
    }
}

/// Check if an error is PostgreSQL SQLSTATE 22021 (`character_not_in_repertoire`).
#[must_use]
pub fn is_pg_invalid_encoding(err: &DbError) -> bool {
    matches!(
        err,
        DbError::Sqlx(sqlx::Error::Database(db_err))
            if db_err.code().as_deref() == Some("22021")
    )
}

/// Build `sea-query` `CAST(expr AS BIGINT/INTEGER/SIGNED)` expression for sums/counts across dialects.
#[must_use]
pub fn cast_as_bigint(driver: DbDriver, expr: SimpleExpr) -> SimpleExpr {
    match driver {
        DbDriver::Sqlite => expr.cast_as(Alias::new("INTEGER")),
        DbDriver::Postgres | DbDriver::Mssql => expr.cast_as(Alias::new("BIGINT")),
        DbDriver::Mysql | DbDriver::Maria => expr.cast_as(Alias::new("SIGNED")),
    }
}

/// Apply `ApiKey` role scoping predicates onto a `short_urls` alias `s` in `sea-query`.
pub fn apply_api_key_scope_sea(
    stmt: &mut SelectStatement,
    short_url_alias: &str,
    api_key: Option<&ApiKey>,
) {
    let Some(key) = api_key else {
        return;
    };
    let alias = Alias::new(short_url_alias);
    if key.is_authored_only() {
        stmt.and_where(Expr::col((alias.clone(), Alias::new("author_api_key_id"))).eq(key.id));
    }
    if let Some((domain_id, authority)) = key.domain_role_scope() {
        match domain_id {
            Some(dom_id) => {
                stmt.and_where(Expr::col((alias, Alias::new("domain_id"))).eq(dom_id));
            }
            None => {
                if let Some(auth) = authority {
                    let mut sub = sea_query::Query::select();
                    sub.expr(Expr::cust("1"))
                        .from_as(Alias::new("domains"), Alias::new("d_scope"))
                        .and_where(
                            Expr::col((Alias::new("d_scope"), Alias::new("id")))
                                .equals((Alias::new(short_url_alias), Alias::new("domain_id"))),
                        )
                        .and_where(
                            Expr::col((Alias::new("d_scope"), Alias::new("authority"))).eq(auth),
                        );
                    stmt.and_where(Expr::exists(sub));
                } else {
                    stmt.and_where(Expr::cust("1 = 0"));
                }
            }
        }
    }
}

/// Append `ApiKey` role scoping clauses onto a T-SQL `WHERE` builder (`@P1`, `@P2`, ...).
pub fn append_api_key_scope_mssql(
    clauses: &mut Vec<String>,
    params: &mut Vec<MssqlParam>,
    short_url_alias: &str,
    api_key: Option<&ApiKey>,
) {
    let Some(key) = api_key else {
        return;
    };
    if key.is_authored_only() {
        params.push(MssqlParam::I64(key.id));
        clauses.push(format!("{short_url_alias}.author_api_key_id = @P{}", params.len()));
    }
    if let Some((domain_id, authority)) = key.domain_role_scope() {
        match domain_id {
            Some(dom_id) => {
                params.push(MssqlParam::I64(dom_id));
                clauses.push(format!("{short_url_alias}.domain_id = @P{}", params.len()));
            }
            None => {
                if let Some(auth) = authority {
                    params.push(MssqlParam::String(auth.to_string()));
                    clauses.push(format!(
                        "EXISTS (SELECT 1 FROM domains d_scope WHERE d_scope.id = {short_url_alias}.domain_id AND d_scope.authority = @P{})",
                        params.len()
                    ));
                } else {
                    clauses.push("1 = 0".to_string());
                }
            }
        }
    }
}

/// Escape SQL `LIKE` wildcard characters (`\`, `%`, `_`) using `\` as the escape character,
/// wrapping the lowercased term in `%...%`.
#[must_use]
pub fn escape_like_pattern(term: &str) -> String {
    let lower = term.to_lowercase();
    let mut escaped = String::with_capacity(lower.len() + 8);
    escaped.push('%');
    for ch in lower.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            _ => escaped.push(ch),
        }
    }
    escaped.push('%');
    escaped
}

/// Type alias for MSSQL client connection inside helpers.
pub type MssqlClient = tiberius::Client<Compat<TcpStream>>;

impl DbTx<'_> {
    /// Serialize changes to one link. Orphan visits share a stable schema row.
    pub async fn lock_link(&mut self, id: Option<i64>) -> DbResult<()> {
        if self.driver() == DbDriver::Sqlite {
            return Ok(());
        }
        let mut q = sea_query::Query::select();
        if let Some(id) = id {
            q.column(Alias::new("id"))
                .from(Alias::new("short_urls"))
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .lock_exclusive();
            self.select_optional(
                &q,
                "SELECT id FROM short_urls WITH (UPDLOCK,HOLDLOCK) WHERE id=@P1",
                &[MssqlParam::I64(id)],
            )
            .await?;
        } else {
            q.column(Alias::new("version"))
                .from(Alias::new("_shlink_migrations"))
                .and_where(Expr::col(Alias::new("version")).eq("0001_initial_schema"))
                .lock_exclusive();
            self.select_optional(&q,"SELECT version FROM _shlink_migrations WITH (UPDLOCK,HOLDLOCK) WHERE version='0001_initial_schema'",&[]).await?;
        }
        Ok(())
    }

    pub async fn prune_locations(&mut self) -> DbResult<()> {
        let mut q = sea_query::Query::delete();
        q.from_table(Alias::new("visit_locations")).and_where(Expr::cust(
            "NOT EXISTS (SELECT 1 FROM visits WHERE visits.visit_location_id=visit_locations.id)",
        ));
        self.delete(&q,"DELETE FROM visit_locations WHERE NOT EXISTS (SELECT 1 FROM visits WHERE visits.visit_location_id=visit_locations.id)",&[]).await?;
        Ok(())
    }
}
