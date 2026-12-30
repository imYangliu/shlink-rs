use chrono::Utc;
use sea_query::{Alias, Expr, Order, Query};
use shlink_core::{GeolocationDbUpdate, GeolocationDbUpdateStatus, crop_utf8_chars};

use crate::dialect::{DbRowAccess, MssqlParam, to_naive_utc};
use crate::error::DbResult;
use crate::pool::DatabasePool;
use crate::repo::common::OwnedRow;

#[derive(Clone)]
pub struct GeolocationUpdateRepo {
    pool: DatabasePool,
}

impl GeolocationUpdateRepo {
    #[must_use]
    pub const fn new(pool: DatabasePool) -> Self {
        Self { pool }
    }

    pub async fn recent_updates(
        &self,
        filesystem_id: &str,
        limit: usize,
    ) -> DbResult<Vec<GeolocationDbUpdate>> {
        let row_limit = u64::try_from(limit.max(1)).unwrap_or(15);
        let mssql_limit = i64::try_from(row_limit).unwrap_or(15);

        let mut stmt = Query::select();
        stmt.columns([
            Alias::new("id"),
            Alias::new("date_created"),
            Alias::new("date_updated"),
            Alias::new("status"),
            Alias::new("error"),
            Alias::new("reason"),
            Alias::new("filesystem_id"),
        ])
        .from(Alias::new("geolocation_db_updates"))
        .and_where(Expr::col(Alias::new("filesystem_id")).eq(filesystem_id))
        .order_by(Alias::new("date_created"), Order::Desc)
        .order_by(Alias::new("id"), Order::Desc)
        .limit(row_limit);

        let mssql_sql = "SELECT TOP (@P2) id, date_created, date_updated, status, error, reason, filesystem_id FROM geolocation_db_updates WHERE filesystem_id = @P1 ORDER BY date_created DESC, id DESC";
        let rows = self
            .pool
            .select_all(
                &stmt,
                mssql_sql,
                &[MssqlParam::String(filesystem_id.to_string()), MssqlParam::I64(mssql_limit)],
            )
            .await?;

        rows.iter().map(map_geo_row).collect()
    }

    pub async fn insert_started(
        &self,
        reason: &str,
        filesystem_id: &str,
    ) -> DbResult<GeolocationDbUpdate> {
        let now = Utc::now();
        let now_naive = to_naive_utc(now);
        let clean_reason = crop_utf8_chars(reason, 1024);
        let clean_fs_id = crop_utf8_chars(filesystem_id, 512);
        let status = GeolocationDbUpdateStatus::InProgress;

        let mut tx = self.pool.begin_tx().await?;
        // Coordinate downloaders even when Redis is absent.
        tx.lock_link(None).await?;
        let mut recent = Query::select();
        recent
            .columns([Alias::new("status"), Alias::new("date_created")])
            .from(Alias::new("geolocation_db_updates"))
            .and_where(Expr::col(Alias::new("filesystem_id")).eq(clean_fs_id.clone()))
            .order_by(Alias::new("id"), Order::Desc)
            .limit(1);
        let latest=tx.select_optional(
            &recent,
            "SELECT TOP 1 status,date_created FROM geolocation_db_updates WHERE filesystem_id=@P1 ORDER BY id DESC",
            &[MssqlParam::String(clean_fs_id.clone())],
        ).await?;
        if let Some(row) = latest
            && row.get_string("status")? == status.as_str()
            && now - row.get_dt("date_created")? < chrono::Duration::minutes(10)
        {
            return Err(crate::DbError::Pool("GeoLite download already in progress".into()));
        }
        let mut insert_stmt = Query::insert();
        insert_stmt
            .into_table(Alias::new("geolocation_db_updates"))
            .columns([
                Alias::new("date_created"),
                Alias::new("date_updated"),
                Alias::new("status"),
                Alias::new("error"),
                Alias::new("reason"),
                Alias::new("filesystem_id"),
            ])
            .values_panic([
                now_naive.into(),
                Option::<chrono::NaiveDateTime>::None.into(),
                status.as_str().into(),
                Option::<String>::None.into(),
                clean_reason.clone().into(),
                clean_fs_id.clone().into(),
            ]);

        let mssql_sql = "INSERT INTO geolocation_db_updates (date_created, date_updated, status, error, reason, filesystem_id) OUTPUT INSERTED.id VALUES (@P1, NULL, @P2, NULL, @P3, @P4)";
        let id = tx
            .insert_returning_id(
                &insert_stmt,
                mssql_sql,
                &[
                    MssqlParam::DateTime(now_naive),
                    MssqlParam::String(status.as_str().to_string()),
                    MssqlParam::String(clean_reason.clone()),
                    MssqlParam::String(clean_fs_id.clone()),
                ],
            )
            .await?;
        tx.commit().await?;

        Ok(GeolocationDbUpdate {
            id,
            date_created: now_naive.and_utc(),
            date_updated: None,
            status,
            error: None,
            reason: clean_reason,
            filesystem_id: clean_fs_id,
        })
    }

    pub async fn finish_success(&self, id: i64) -> DbResult<()> {
        let now_naive = to_naive_utc(Utc::now());
        let status = GeolocationDbUpdateStatus::Success.as_str();

        let mut update_stmt = Query::update();
        update_stmt
            .table(Alias::new("geolocation_db_updates"))
            .value(Alias::new("status"), status)
            .value(Alias::new("error"), Option::<String>::None)
            .value(Alias::new("date_updated"), now_naive)
            .and_where(Expr::col(Alias::new("id")).eq(id));

        self.pool
            .update_query(
                &update_stmt,
                "UPDATE geolocation_db_updates SET status = @P1, error = NULL, date_updated = @P2 WHERE id = @P3",
                &[
                    MssqlParam::String(status.to_string()),
                    MssqlParam::DateTime(now_naive),
                    MssqlParam::I64(id),
                ],
            )
            .await?;
        Ok(())
    }

    pub async fn finish_error(&self, id: i64, error: &str) -> DbResult<()> {
        let now_naive = to_naive_utc(Utc::now());
        let status = GeolocationDbUpdateStatus::Error.as_str();
        let clean_error = crop_utf8_chars(error, 1024);

        let mut update_stmt = Query::update();
        update_stmt
            .table(Alias::new("geolocation_db_updates"))
            .value(Alias::new("status"), status)
            .value(Alias::new("error"), Some(clean_error.clone()))
            .value(Alias::new("date_updated"), now_naive)
            .and_where(Expr::col(Alias::new("id")).eq(id));

        self.pool
            .update_query(
                &update_stmt,
                "UPDATE geolocation_db_updates SET status = @P1, error = @P2, date_updated = @P3 WHERE id = @P4",
                &[
                    MssqlParam::String(status.to_string()),
                    MssqlParam::String(clean_error),
                    MssqlParam::DateTime(now_naive),
                    MssqlParam::I64(id),
                ],
            )
            .await?;
        Ok(())
    }
}

fn map_geo_row(row: &OwnedRow) -> DbResult<GeolocationDbUpdate> {
    let status_raw = row.get_string("status")?;
    let status = GeolocationDbUpdateStatus::from_str_opt(&status_raw)
        .unwrap_or(GeolocationDbUpdateStatus::Error);
    Ok(GeolocationDbUpdate {
        id: row.get_i64("id")?,
        date_created: row.get_dt("date_created")?,
        date_updated: row.get_opt_dt("date_updated")?,
        status,
        error: row.get_opt_string("error")?,
        reason: row.get_string("reason")?,
        filesystem_id: row.get_string("filesystem_id")?,
    })
}
