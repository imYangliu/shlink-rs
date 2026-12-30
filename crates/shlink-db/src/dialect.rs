use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Utc};
use sea_query::{
    DeleteStatement, InsertStatement, MysqlQueryBuilder, PostgresQueryBuilder, SelectStatement,
    SqliteQueryBuilder, UpdateStatement, Value as SeaValue, Values as SeaValues,
};
use shlink_core::DbDriver;
use sqlx::mysql::{MySqlArguments, MySqlRow};
use sqlx::postgres::{PgArguments, PgRow};
use sqlx::sqlite::{SqliteArguments, SqliteRow};
use sqlx::{MySql, Postgres, Row, Sqlite};
use tiberius::{Client, Row as TiberiusRow};
use tokio::net::TcpStream;
use tokio_util::compat::Compat;

use crate::error::{DbError, DbResult};

/// Truncate a `DateTime<Utc>` to whole-second UTC `NaiveDateTime` so all 5 engines store
/// and compare timestamps with identical second-level precision.
#[must_use]
pub fn to_naive_utc(dt: DateTime<Utc>) -> NaiveDateTime {
    let naive = dt.naive_utc();
    let time = NaiveTime::from_hms_opt(naive.hour(), naive.minute(), naive.second())
        .unwrap_or(naive.time());
    NaiveDateTime::new(naive.date(), time)
}

/// Parse a timestamp string returned by SQLite (if stored as text).
pub fn parse_sqlite_datetime(raw: &str) -> DbResult<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    for fmt in
        ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M:%S%.f"]
    {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Ok(ndt.and_utc());
        }
    }
    if let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        && let Some(ndt) = nd.and_hms_opt(0, 0, 0)
    {
        return Ok(ndt.and_utc());
    }
    Err(DbError::Config(format!("invalid SQLite datetime value: '{raw}'")))
}

/// Owned parameter enum for `tiberius` MSSQL queries (`@P1`, `@P2`, ...).
#[derive(Debug, Clone)]
pub enum MssqlParam {
    I32(i32),
    OptI32(Option<i32>),
    I64(i64),
    OptI64(Option<i64>),
    Bool(bool),
    F64(f64),
    String(String),
    OptString(Option<String>),
    Bytes(Vec<u8>),
    DateTime(NaiveDateTime),
    OptDateTime(Option<NaiveDateTime>),
}

impl MssqlParam {
    pub fn bind_to<'a>(&'a self, q: &mut tiberius::Query<'a>) {
        match self {
            Self::I32(v) => q.bind(*v),
            Self::OptI32(v) => q.bind(*v),
            Self::I64(v) => q.bind(*v),
            Self::OptI64(v) => q.bind(*v),
            Self::Bool(v) => q.bind(*v),
            Self::F64(v) => q.bind(*v),
            Self::String(v) => q.bind(v.as_str()),
            Self::OptString(v) => q.bind(v.as_deref()),
            Self::Bytes(v) => q.bind(v.as_slice()),
            Self::DateTime(v) => q.bind(*v),
            Self::OptDateTime(v) => q.bind(*v),
        }
    }
}

#[must_use]
pub fn build_mssql_query<'a>(sql: &'a str, params: &'a [MssqlParam]) -> tiberius::Query<'a> {
    let mut q = tiberius::Query::new(sql);
    for p in params {
        p.bind_to(&mut q);
    }
    q
}

pub async fn mssql_fetch_all(
    conn: &mut Client<Compat<TcpStream>>,
    sql: &str,
    params: &[MssqlParam],
) -> DbResult<Vec<TiberiusRow>> {
    let q = build_mssql_query(sql, params);
    let rows = q.query(conn).await?.into_first_result().await?;
    Ok(rows)
}

pub async fn mssql_fetch_optional(
    conn: &mut Client<Compat<TcpStream>>,
    sql: &str,
    params: &[MssqlParam],
) -> DbResult<Option<TiberiusRow>> {
    let mut rows = mssql_fetch_all(conn, sql, params).await?;
    if rows.is_empty() { Ok(None) } else { Ok(Some(rows.swap_remove(0))) }
}

pub async fn mssql_execute(
    conn: &mut Client<Compat<TcpStream>>,
    sql: &str,
    params: &[MssqlParam],
) -> DbResult<u64> {
    let q = build_mssql_query(sql, params);
    let res = q.execute(conn).await?;
    Ok(res.total())
}

#[must_use]
pub fn build_select(driver: DbDriver, stmt: &SelectStatement) -> (String, SeaValues) {
    match driver {
        DbDriver::Sqlite => stmt.build(SqliteQueryBuilder),
        DbDriver::Postgres => stmt.build(PostgresQueryBuilder),
        DbDriver::Mysql | DbDriver::Maria => stmt.build(MysqlQueryBuilder),
        DbDriver::Mssql => unreachable!("MSSQL uses dedicated T-SQL builder"),
    }
}

#[must_use]
pub fn build_insert(driver: DbDriver, stmt: &InsertStatement) -> (String, SeaValues) {
    match driver {
        DbDriver::Sqlite => stmt.build(SqliteQueryBuilder),
        DbDriver::Postgres => stmt.build(PostgresQueryBuilder),
        DbDriver::Mysql | DbDriver::Maria => stmt.build(MysqlQueryBuilder),
        DbDriver::Mssql => unreachable!("MSSQL uses dedicated T-SQL builder"),
    }
}

#[must_use]
pub fn build_update(driver: DbDriver, stmt: &UpdateStatement) -> (String, SeaValues) {
    match driver {
        DbDriver::Sqlite => stmt.build(SqliteQueryBuilder),
        DbDriver::Postgres => stmt.build(PostgresQueryBuilder),
        DbDriver::Mysql | DbDriver::Maria => stmt.build(MysqlQueryBuilder),
        DbDriver::Mssql => unreachable!("MSSQL uses dedicated T-SQL builder"),
    }
}

#[must_use]
pub fn build_delete(driver: DbDriver, stmt: &DeleteStatement) -> (String, SeaValues) {
    match driver {
        DbDriver::Sqlite => stmt.build(SqliteQueryBuilder),
        DbDriver::Postgres => stmt.build(PostgresQueryBuilder),
        DbDriver::Mysql | DbDriver::Maria => stmt.build(MysqlQueryBuilder),
        DbDriver::Mssql => unreachable!("MSSQL uses dedicated T-SQL builder"),
    }
}

pub fn bind_sqlite<'q>(
    mut q: sqlx::query::Query<'q, Sqlite, SqliteArguments<'q>>,
    values: &'q SeaValues,
) -> sqlx::query::Query<'q, Sqlite, SqliteArguments<'q>> {
    for val in &values.0 {
        q = match val {
            SeaValue::Bool(v) => q.bind(*v),
            SeaValue::TinyInt(v) => q.bind(v.map(i16::from)),
            SeaValue::SmallInt(v) => q.bind(*v),
            SeaValue::Int(v) => q.bind(*v),
            SeaValue::BigInt(v) => q.bind(*v),
            SeaValue::TinyUnsigned(v) => q.bind(v.map(i16::from)),
            SeaValue::SmallUnsigned(v) => q.bind(v.map(i32::from)),
            SeaValue::Unsigned(v) => q.bind(v.map(i64::from)),
            SeaValue::BigUnsigned(v) => q.bind(v.map(|u| i64::try_from(u).unwrap_or(i64::MAX))),
            SeaValue::Float(v) => q.bind(*v),
            SeaValue::Double(v) => q.bind(*v),
            SeaValue::String(v) => q.bind(v.as_deref()),
            SeaValue::Char(v) => q.bind(v.map(|c| c.to_string())),
            SeaValue::Bytes(v) => q.bind(v.as_deref()),
            SeaValue::ChronoDateTime(v) => q.bind(v.as_deref().copied()),
            SeaValue::ChronoDateTimeUtc(v) => q.bind(v.as_deref().copied().map(to_naive_utc)),
            _ => q.bind(Option::<String>::None),
        };
    }
    q
}

pub fn bind_pg<'q>(
    mut q: sqlx::query::Query<'q, Postgres, PgArguments>,
    values: &'q SeaValues,
) -> sqlx::query::Query<'q, Postgres, PgArguments> {
    for val in &values.0 {
        q = match val {
            SeaValue::Bool(v) => q.bind(*v),
            SeaValue::TinyInt(v) => q.bind(v.map(i16::from)),
            SeaValue::SmallInt(v) => q.bind(*v),
            SeaValue::Int(v) => q.bind(*v),
            SeaValue::BigInt(v) => q.bind(*v),
            SeaValue::TinyUnsigned(v) => q.bind(v.map(i16::from)),
            SeaValue::SmallUnsigned(v) => q.bind(v.map(i32::from)),
            SeaValue::Unsigned(v) => q.bind(v.map(i64::from)),
            SeaValue::BigUnsigned(v) => q.bind(v.map(|u| i64::try_from(u).unwrap_or(i64::MAX))),
            SeaValue::Float(v) => q.bind(*v),
            SeaValue::Double(v) => q.bind(*v),
            SeaValue::String(v) => q.bind(v.as_deref()),
            SeaValue::Char(v) => q.bind(v.map(|c| c.to_string())),
            SeaValue::Bytes(v) => q.bind(v.as_deref()),
            SeaValue::ChronoDateTime(v) => q.bind(v.as_deref().copied()),
            SeaValue::ChronoDateTimeUtc(v) => q.bind(v.as_deref().copied().map(to_naive_utc)),
            _ => q.bind(Option::<String>::None),
        };
    }
    q
}

pub fn bind_mysql<'q>(
    mut q: sqlx::query::Query<'q, MySql, MySqlArguments>,
    values: &'q SeaValues,
) -> sqlx::query::Query<'q, MySql, MySqlArguments> {
    for val in &values.0 {
        q = match val {
            SeaValue::Bool(v) => q.bind(*v),
            SeaValue::TinyInt(v) => q.bind(*v),
            SeaValue::SmallInt(v) => q.bind(*v),
            SeaValue::Int(v) => q.bind(*v),
            SeaValue::BigInt(v) => q.bind(*v),
            SeaValue::TinyUnsigned(v) => q.bind(v.map(i16::from)),
            SeaValue::SmallUnsigned(v) => q.bind(v.map(i32::from)),
            SeaValue::Unsigned(v) => q.bind(v.map(i64::from)),
            SeaValue::BigUnsigned(v) => q.bind(v.map(|u| i64::try_from(u).unwrap_or(i64::MAX))),
            SeaValue::Float(v) => q.bind(*v),
            SeaValue::Double(v) => q.bind(*v),
            SeaValue::String(v) => q.bind(v.as_deref()),
            SeaValue::Char(v) => q.bind(v.map(|c| c.to_string())),
            SeaValue::Bytes(v) => q.bind(v.as_deref()),
            SeaValue::ChronoDateTime(v) => q.bind(v.as_deref().copied()),
            SeaValue::ChronoDateTimeUtc(v) => q.bind(v.as_deref().copied().map(to_naive_utc)),
            _ => q.bind(Option::<String>::None),
        };
    }
    q
}

/// Uniform column accessor across SQLite, PostgreSQL, MySQL/MariaDB, and MSSQL rows.
pub trait DbRowAccess {
    fn get_i64(&self, col: &str) -> DbResult<i64>;
    fn get_opt_i64(&self, col: &str) -> DbResult<Option<i64>>;
    fn get_i32(&self, col: &str) -> DbResult<i32>;
    fn get_opt_i32(&self, col: &str) -> DbResult<Option<i32>>;
    fn get_bool(&self, col: &str) -> DbResult<bool>;
    fn get_string(&self, col: &str) -> DbResult<String>;
    fn get_opt_string(&self, col: &str) -> DbResult<Option<String>>;
    fn get_f64(&self, col: &str) -> DbResult<f64>;
    fn get_bytes(&self, col: &str) -> DbResult<Vec<u8>>;
    fn get_dt(&self, col: &str) -> DbResult<DateTime<Utc>>;
    fn get_opt_dt(&self, col: &str) -> DbResult<Option<DateTime<Utc>>>;
}

impl DbRowAccess for SqliteRow {
    fn get_i64(&self, col: &str) -> DbResult<i64> {
        Ok(self.try_get::<i64, _>(col)?)
    }

    fn get_opt_i64(&self, col: &str) -> DbResult<Option<i64>> {
        Ok(self.try_get::<Option<i64>, _>(col)?)
    }

    fn get_i32(&self, col: &str) -> DbResult<i32> {
        Ok(self.try_get::<i32, _>(col)?)
    }

    fn get_opt_i32(&self, col: &str) -> DbResult<Option<i32>> {
        Ok(self.try_get::<Option<i32>, _>(col)?)
    }

    fn get_bool(&self, col: &str) -> DbResult<bool> {
        Ok(self.try_get::<bool, _>(col)?)
    }

    fn get_string(&self, col: &str) -> DbResult<String> {
        match self.try_get::<String, _>(col) {
            Ok(s) => Ok(s),
            Err(sqlx::Error::ColumnDecode { .. }) => {
                let bytes = self.try_get::<Vec<u8>, _>(col)?;
                String::from_utf8(bytes).map_err(|e| {
                    DbError::Config(format!("invalid UTF-8 in MySQL column '{col}': {e}"))
                })
            }
            Err(e) => Err(e.into()),
        }
    }

    fn get_opt_string(&self, col: &str) -> DbResult<Option<String>> {
        match self.try_get::<Option<String>, _>(col) {
            Ok(opt) => Ok(opt),
            Err(sqlx::Error::ColumnDecode { .. }) => {
                let opt_bytes = self.try_get::<Option<Vec<u8>>, _>(col)?;
                opt_bytes
                    .map(|bytes| {
                        String::from_utf8(bytes).map_err(|e| {
                            DbError::Config(format!("invalid UTF-8 in MySQL column '{col}': {e}"))
                        })
                    })
                    .transpose()
            }
            Err(e) => Err(e.into()),
        }
    }

    fn get_f64(&self, col: &str) -> DbResult<f64> {
        Ok(self.try_get::<f64, _>(col)?)
    }

    fn get_bytes(&self, col: &str) -> DbResult<Vec<u8>> {
        Ok(self.try_get::<Vec<u8>, _>(col)?)
    }

    fn get_dt(&self, col: &str) -> DbResult<DateTime<Utc>> {
        if let Ok(ndt) = self.try_get::<NaiveDateTime, _>(col) {
            return Ok(ndt.and_utc());
        }
        let s = self.try_get::<String, _>(col)?;
        parse_sqlite_datetime(&s)
    }

    fn get_opt_dt(&self, col: &str) -> DbResult<Option<DateTime<Utc>>> {
        if let Ok(opt) = self.try_get::<Option<NaiveDateTime>, _>(col) {
            return Ok(opt.map(|ndt| ndt.and_utc()));
        }
        let opt = self.try_get::<Option<String>, _>(col)?;
        opt.map(|s| parse_sqlite_datetime(&s)).transpose()
    }
}

impl DbRowAccess for PgRow {
    fn get_i64(&self, col: &str) -> DbResult<i64> {
        if let Ok(v) = self.try_get::<i64, _>(col) {
            return Ok(v);
        }
        Ok(i64::from(self.try_get::<i32, _>(col)?))
    }

    fn get_opt_i64(&self, col: &str) -> DbResult<Option<i64>> {
        if let Ok(v) = self.try_get::<Option<i64>, _>(col) {
            return Ok(v);
        }
        Ok(self.try_get::<Option<i32>, _>(col)?.map(i64::from))
    }

    fn get_i32(&self, col: &str) -> DbResult<i32> {
        Ok(self.try_get::<i32, _>(col)?)
    }

    fn get_opt_i32(&self, col: &str) -> DbResult<Option<i32>> {
        Ok(self.try_get::<Option<i32>, _>(col)?)
    }

    fn get_bool(&self, col: &str) -> DbResult<bool> {
        Ok(self.try_get::<bool, _>(col)?)
    }

    fn get_string(&self, col: &str) -> DbResult<String> {
        match self.try_get::<String, _>(col) {
            Ok(s) => Ok(s),
            Err(sqlx::Error::ColumnDecode { .. }) => {
                let bytes = self.try_get::<Vec<u8>, _>(col)?;
                String::from_utf8(bytes).map_err(|e| {
                    DbError::Config(format!("invalid UTF-8 in MySQL column '{col}': {e}"))
                })
            }
            Err(e) => Err(e.into()),
        }
    }

    fn get_opt_string(&self, col: &str) -> DbResult<Option<String>> {
        match self.try_get::<Option<String>, _>(col) {
            Ok(opt) => Ok(opt),
            Err(sqlx::Error::ColumnDecode { .. }) => {
                let opt_bytes = self.try_get::<Option<Vec<u8>>, _>(col)?;
                opt_bytes
                    .map(|bytes| {
                        String::from_utf8(bytes).map_err(|e| {
                            DbError::Config(format!("invalid UTF-8 in MySQL column '{col}': {e}"))
                        })
                    })
                    .transpose()
            }
            Err(e) => Err(e.into()),
        }
    }

    fn get_f64(&self, col: &str) -> DbResult<f64> {
        Ok(self.try_get::<f64, _>(col)?)
    }

    fn get_bytes(&self, col: &str) -> DbResult<Vec<u8>> {
        Ok(self.try_get::<Vec<u8>, _>(col)?)
    }

    fn get_dt(&self, col: &str) -> DbResult<DateTime<Utc>> {
        Ok(self.try_get::<NaiveDateTime, _>(col)?.and_utc())
    }

    fn get_opt_dt(&self, col: &str) -> DbResult<Option<DateTime<Utc>>> {
        Ok(self.try_get::<Option<NaiveDateTime>, _>(col)?.map(|ndt| ndt.and_utc()))
    }
}

impl DbRowAccess for MySqlRow {
    fn get_i64(&self, col: &str) -> DbResult<i64> {
        if let Ok(v) = self.try_get::<i64, _>(col) {
            return Ok(v);
        }
        if let Ok(v) = self.try_get::<i32, _>(col) {
            return Ok(i64::from(v));
        }
        let u = self.try_get::<u64, _>(col)?;
        Ok(i64::try_from(u).unwrap_or(i64::MAX))
    }

    fn get_opt_i64(&self, col: &str) -> DbResult<Option<i64>> {
        if let Ok(v) = self.try_get::<Option<i64>, _>(col) {
            return Ok(v);
        }
        Ok(self.try_get::<Option<i32>, _>(col)?.map(i64::from))
    }

    fn get_i32(&self, col: &str) -> DbResult<i32> {
        Ok(self.try_get::<i32, _>(col)?)
    }

    fn get_opt_i32(&self, col: &str) -> DbResult<Option<i32>> {
        Ok(self.try_get::<Option<i32>, _>(col)?)
    }

    fn get_bool(&self, col: &str) -> DbResult<bool> {
        if let Ok(b) = self.try_get::<bool, _>(col) {
            return Ok(b);
        }
        Ok(self.try_get::<i8, _>(col)? != 0)
    }

    fn get_string(&self, col: &str) -> DbResult<String> {
        match self.try_get::<String, _>(col) {
            Ok(s) => Ok(s),
            Err(sqlx::Error::ColumnDecode { .. }) => {
                let bytes = self.try_get::<Vec<u8>, _>(col)?;
                String::from_utf8(bytes).map_err(|e| {
                    DbError::Config(format!("invalid UTF-8 in MySQL column '{col}': {e}"))
                })
            }
            Err(e) => Err(e.into()),
        }
    }

    fn get_opt_string(&self, col: &str) -> DbResult<Option<String>> {
        match self.try_get::<Option<String>, _>(col) {
            Ok(opt) => Ok(opt),
            Err(sqlx::Error::ColumnDecode { .. }) => {
                let opt_bytes = self.try_get::<Option<Vec<u8>>, _>(col)?;
                opt_bytes
                    .map(|bytes| {
                        String::from_utf8(bytes).map_err(|e| {
                            DbError::Config(format!("invalid UTF-8 in MySQL column '{col}': {e}"))
                        })
                    })
                    .transpose()
            }
            Err(e) => Err(e.into()),
        }
    }

    fn get_f64(&self, col: &str) -> DbResult<f64> {
        Ok(self.try_get::<f64, _>(col)?)
    }

    fn get_bytes(&self, col: &str) -> DbResult<Vec<u8>> {
        Ok(self.try_get::<Vec<u8>, _>(col)?)
    }

    fn get_dt(&self, col: &str) -> DbResult<DateTime<Utc>> {
        Ok(self.try_get::<NaiveDateTime, _>(col)?.and_utc())
    }

    fn get_opt_dt(&self, col: &str) -> DbResult<Option<DateTime<Utc>>> {
        Ok(self.try_get::<Option<NaiveDateTime>, _>(col)?.map(|ndt| ndt.and_utc()))
    }
}

impl DbRowAccess for TiberiusRow {
    fn get_i64(&self, col: &str) -> DbResult<i64> {
        if let Ok(Some(v)) = self.try_get::<i64, _>(col) {
            return Ok(v);
        }
        if let Ok(Some(v)) = self.try_get::<i32, _>(col) {
            return Ok(i64::from(v));
        }
        Err(DbError::Pool(format!("missing or invalid i64 column '{col}'")))
    }

    fn get_opt_i64(&self, col: &str) -> DbResult<Option<i64>> {
        if let Ok(v) = self.try_get::<i64, _>(col) {
            return Ok(v);
        }
        Ok(self.try_get::<i32, _>(col)?.map(i64::from))
    }

    fn get_i32(&self, col: &str) -> DbResult<i32> {
        self.try_get::<i32, _>(col)?
            .ok_or_else(|| DbError::Pool(format!("missing i32 column '{col}'")))
    }

    fn get_opt_i32(&self, col: &str) -> DbResult<Option<i32>> {
        Ok(self.try_get::<i32, _>(col)?)
    }

    fn get_bool(&self, col: &str) -> DbResult<bool> {
        self.try_get::<bool, _>(col)?
            .ok_or_else(|| DbError::Pool(format!("missing bool column '{col}'")))
    }

    fn get_string(&self, col: &str) -> DbResult<String> {
        self.try_get::<&str, _>(col)?
            .map(str::to_string)
            .ok_or_else(|| DbError::Pool(format!("missing string column '{col}'")))
    }

    fn get_opt_string(&self, col: &str) -> DbResult<Option<String>> {
        Ok(self.try_get::<&str, _>(col)?.map(str::to_string))
    }

    fn get_f64(&self, col: &str) -> DbResult<f64> {
        self.try_get::<f64, _>(col)?
            .ok_or_else(|| DbError::Pool(format!("missing f64 column '{col}'")))
    }

    fn get_bytes(&self, col: &str) -> DbResult<Vec<u8>> {
        self.try_get::<&[u8], _>(col)?
            .map(<[u8]>::to_vec)
            .ok_or_else(|| DbError::Pool(format!("missing bytes column '{col}'")))
    }

    fn get_dt(&self, col: &str) -> DbResult<DateTime<Utc>> {
        self.try_get::<NaiveDateTime, _>(col)?
            .map(|ndt| ndt.and_utc())
            .ok_or_else(|| DbError::Pool(format!("missing datetime column '{col}'")))
    }

    fn get_opt_dt(&self, col: &str) -> DbResult<Option<DateTime<Utc>>> {
        Ok(self.try_get::<NaiveDateTime, _>(col)?.map(|ndt| ndt.and_utc()))
    }
}
