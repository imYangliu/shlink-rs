use std::fmt::Write;

use chrono::{DateTime, Utc};
use rand::Rng;
use sea_query::{Alias, Expr, ExprTrait, Func, JoinType, LikeExpr, Order, Query, SelectStatement};
use shlink_core::{
    ApiKey, CoreError, DEFAULT_AUTHORITY, DateRange, DbDriver, ListOrphanVisitsParams,
    ListVisitsParams, OrphanVisitDto, Pagination, ShortUrlIdentifier, VisitDto, VisitLocationDto,
    VisitStats, VisitType, Visitor, VisitsSummary, normalize_tag,
};

use crate::dialect::{DbRowAccess, MssqlParam, mssql_execute, to_naive_utc};
use crate::error::{DbError, DbResult};
use crate::pool::DatabasePool;
use crate::repo::common::{
    DbTx, OwnedRow, append_api_key_scope_mssql, apply_api_key_scope_sea, cast_as_bigint,
    escape_like_pattern,
};
use crate::repo::domain::DomainRepo;
use crate::repo::short_url::ShortUrlRepo;
use crate::repo::tag::TagRepo;

/// Input payload for persisting a visit and updating its atomic counter slot.
#[derive(Debug, Clone)]
pub struct RecordVisitInput {
    pub short_url_id: Option<i64>,
    pub visit_type: VisitType,
    pub visitor: Visitor,
    pub date: DateTime<Utc>,
}

/// Minimal visit record returned for geolocation backfill (`visit:locate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnlocatedVisit {
    pub id: i64,
    pub remote_addr: Option<String>,
    pub date: DateTime<Utc>,
}

/// Visit record enriched with short URL context for external integrations (`integration:matomo:send-visits`).
#[derive(Debug, Clone, PartialEq)]
pub struct VisitWithContext {
    pub id: i64,
    pub visit: VisitDto,
    pub visit_type: VisitType,
    pub remote_addr: Option<String>,
    pub short_code: Option<String>,
    pub domain: Option<String>,
}

#[derive(Clone)]
pub struct VisitRepo {
    pool: DatabasePool,
}

impl VisitRepo {
    #[must_use]
    pub const fn new(pool: DatabasePool) -> Self {
        Self { pool }
    }

    pub async fn record_visit(&self, input: &RecordVisitInput) -> DbResult<i64> {
        self.insert_visit(input, None)
            .await?
            .ok_or_else(|| DbError::Pool("Missing visit ID".into()))
    }
    pub async fn import_visit(
        &self,
        input: &RecordVisitInput,
        fingerprint: &str,
    ) -> DbResult<bool> {
        self.insert_visit(input, Some(fingerprint)).await.map(|id| id.is_some())
    }

    /// Import a batch of visits idempotently in chunked transactions (up to 500 visits per tx),
    /// aggregating visit counter deltas per `(short_url_id, potential_bot)` at the end of each chunk.
    #[allow(clippy::too_many_lines)]
    pub async fn import_visits_batch(&self, items: &[(RecordVisitInput, String)]) -> DbResult<u64> {
        if items.is_empty() {
            return Ok(0);
        }

        let mut total_imported = 0_u64;
        for chunk in items.chunks(500) {
            let mut tx = self.pool.begin_tx().await?;

            // Acquire link-level lock once per distinct target in this chunk (keeping deterministic order).
            let mut lock_keys: std::collections::BTreeSet<Option<i64>> =
                std::collections::BTreeSet::new();
            for (input, _) in chunk {
                lock_keys.insert(input.short_url_id);
            }
            for key in lock_keys {
                tx.lock_link(key).await?;
            }

            let mut count_deltas: std::collections::BTreeMap<(Option<i64>, bool), i64> =
                std::collections::BTreeMap::new();

            for (input, fingerprint) in chunk {
                let mut q = Query::select();
                q.column(Alias::new("visit_id"))
                    .from(Alias::new("import_visits"))
                    .and_where(Expr::col(Alias::new("fingerprint")).eq(fingerprint.as_str()));
                if tx
                    .select_optional(
                        &q,
                        "SELECT visit_id FROM import_visits WHERE fingerprint=@P1",
                        &[MssqlParam::String(fingerprint.clone())],
                    )
                    .await?
                    .is_some()
                {
                    continue;
                }

                let location_id = match input.visitor.geolocation.as_ref() {
                    Some(loc) => Some(insert_visit_location_tx(&mut tx, loc).await?),
                    None => None,
                };

                let visit_date = to_naive_utc(input.date);
                let mut ins_visit = Query::insert();
                ins_visit
                    .into_table(Alias::new("visits"))
                    .columns([
                        Alias::new("referer"),
                        Alias::new("date"),
                        Alias::new("remote_addr"),
                        Alias::new("user_agent"),
                        Alias::new("short_url_id"),
                        Alias::new("visit_location_id"),
                        Alias::new("visited_url"),
                        Alias::new("type"),
                        Alias::new("potential_bot"),
                        Alias::new("redirect_url"),
                    ])
                    .values_panic([
                        Some(input.visitor.referer.clone()).into(),
                        visit_date.into(),
                        input.visitor.remote_address.clone().into(),
                        Some(input.visitor.user_agent.clone()).into(),
                        input.short_url_id.into(),
                        location_id.into(),
                        Some(input.visitor.visited_url.clone()).into(),
                        input.visit_type.as_str().into(),
                        input.visitor.potential_bot.into(),
                        input.visitor.redirect_url.clone().into(),
                    ]);

                let mssql_visit_sql = "INSERT INTO visits (referer, [date], remote_addr, user_agent, short_url_id, visit_location_id, visited_url, [type], potential_bot, redirect_url) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9, @P10)";
                let mssql_visit_params = [
                    MssqlParam::OptString(Some(input.visitor.referer.clone())),
                    MssqlParam::DateTime(visit_date),
                    MssqlParam::OptString(input.visitor.remote_address.clone()),
                    MssqlParam::OptString(Some(input.visitor.user_agent.clone())),
                    MssqlParam::OptI64(input.short_url_id),
                    MssqlParam::OptI64(location_id),
                    MssqlParam::OptString(Some(input.visitor.visited_url.clone())),
                    MssqlParam::String(input.visit_type.as_str().to_string()),
                    MssqlParam::Bool(input.visitor.potential_bot),
                    MssqlParam::OptString(input.visitor.redirect_url.clone()),
                ];

                let visit_id = tx
                    .insert_returning_id(&ins_visit, mssql_visit_sql, &mssql_visit_params)
                    .await?;

                let mut ins_fp = Query::insert();
                ins_fp
                    .into_table(Alias::new("import_visits"))
                    .columns([Alias::new("fingerprint"), Alias::new("visit_id")])
                    .values_panic([fingerprint.as_str().into(), visit_id.into()]);
                tx.insert(
                    &ins_fp,
                    "INSERT INTO import_visits(fingerprint,visit_id) VALUES (@P1,@P2)",
                    &[MssqlParam::String(fingerprint.clone()), MssqlParam::I64(visit_id)],
                )
                .await?;

                *count_deltas
                    .entry((input.short_url_id, input.visitor.potential_bot))
                    .or_insert(0) += 1;
                total_imported += 1;
            }

            for ((short_url_id, potential_bot), delta) in count_deltas {
                let slot_id: i32 = rand::thread_rng().gen_range(1..=100);
                upsert_visit_count_by_tx(&mut tx, short_url_id, potential_bot, slot_id, delta)
                    .await?;
            }

            tx.commit().await?;
        }

        Ok(total_imported)
    }
    async fn insert_visit(
        &self,
        input: &RecordVisitInput,
        fingerprint: Option<&str>,
    ) -> DbResult<Option<i64>> {
        let slot_id: i32 = rand::thread_rng().gen_range(1..=100);
        let visit_date = to_naive_utc(input.date);

        let mut tx = self.pool.begin_tx().await?;

        tx.lock_link(input.short_url_id).await?;
        if let Some(key) = fingerprint {
            let mut q = Query::select();
            q.column(Alias::new("visit_id"))
                .from(Alias::new("import_visits"))
                .and_where(Expr::col(Alias::new("fingerprint")).eq(key));
            if tx
                .select_optional(
                    &q,
                    "SELECT visit_id FROM import_visits WHERE fingerprint=@P1",
                    &[MssqlParam::String(key.into())],
                )
                .await?
                .is_some()
            {
                tx.commit().await?;
                return Ok(None);
            }
        }
        let location_id = match input.visitor.geolocation.as_ref() {
            Some(loc) => Some(insert_visit_location_tx(&mut tx, loc).await?),
            None => None,
        };

        let mut ins_visit = Query::insert();
        ins_visit
            .into_table(Alias::new("visits"))
            .columns([
                Alias::new("referer"),
                Alias::new("date"),
                Alias::new("remote_addr"),
                Alias::new("user_agent"),
                Alias::new("short_url_id"),
                Alias::new("visit_location_id"),
                Alias::new("visited_url"),
                Alias::new("type"),
                Alias::new("potential_bot"),
                Alias::new("redirect_url"),
            ])
            .values_panic([
                Some(input.visitor.referer.clone()).into(),
                visit_date.into(),
                input.visitor.remote_address.clone().into(),
                Some(input.visitor.user_agent.clone()).into(),
                input.short_url_id.into(),
                location_id.into(),
                Some(input.visitor.visited_url.clone()).into(),
                input.visit_type.as_str().into(),
                input.visitor.potential_bot.into(),
                input.visitor.redirect_url.clone().into(),
            ]);

        let mssql_visit_sql = "INSERT INTO visits (referer, [date], remote_addr, user_agent, short_url_id, visit_location_id, visited_url, [type], potential_bot, redirect_url) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9, @P10)";
        let mssql_visit_params = [
            MssqlParam::OptString(Some(input.visitor.referer.clone())),
            MssqlParam::DateTime(visit_date),
            MssqlParam::OptString(input.visitor.remote_address.clone()),
            MssqlParam::OptString(Some(input.visitor.user_agent.clone())),
            MssqlParam::OptI64(input.short_url_id),
            MssqlParam::OptI64(location_id),
            MssqlParam::OptString(Some(input.visitor.visited_url.clone())),
            MssqlParam::String(input.visit_type.as_str().to_string()),
            MssqlParam::Bool(input.visitor.potential_bot),
            MssqlParam::OptString(input.visitor.redirect_url.clone()),
        ];

        let visit_id =
            tx.insert_returning_id(&ins_visit, mssql_visit_sql, &mssql_visit_params).await?;

        upsert_visit_count_tx(&mut tx, input.short_url_id, input.visitor.potential_bot, slot_id)
            .await?;

        if let Some(key) = fingerprint {
            let mut q = Query::insert();
            q.into_table(Alias::new("import_visits"))
                .columns([Alias::new("fingerprint"), Alias::new("visit_id")])
                .values_panic([key.into(), visit_id.into()]);
            tx.insert(
                &q,
                "INSERT INTO import_visits(fingerprint,visit_id) VALUES (@P1,@P2)",
                &[MssqlParam::String(key.into()), MssqlParam::I64(visit_id)],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Some(visit_id))
    }

    /// Atomically lock the target `short_urls` row, verify current visits count is below
    /// `max_visits` (when `Some`), and record the visit + slot count in the same transaction.
    /// Returns `Ok(None)` if the short URL does not exist or `max_visits` has already been reached.
    pub async fn record_visit_if_within_max(
        &self,
        short_url_id: i64,
        max_visits: Option<u64>,
        input: &RecordVisitInput,
    ) -> DbResult<Option<i64>> {
        if max_visits == Some(0) {
            return Ok(None);
        }
        let slot_id: i32 = rand::thread_rng().gen_range(1..=100);
        let visit_date = to_naive_utc(input.date);

        let mut tx = self.pool.begin_tx().await?;

        let mut lock_stmt = Query::select();
        lock_stmt
            .column(Alias::new("id"))
            .from(Alias::new("short_urls"))
            .and_where(Expr::col(Alias::new("id")).eq(short_url_id))
            .limit(1);
        if matches!(tx.driver(), DbDriver::Postgres | DbDriver::Mysql | DbDriver::Maria) {
            lock_stmt.lock_exclusive();
        }
        let locked = tx
            .select_optional(
                &lock_stmt,
                "SELECT TOP 1 id FROM short_urls WITH (UPDLOCK, HOLDLOCK) WHERE id = @P1",
                &[MssqlParam::I64(short_url_id)],
            )
            .await?;
        if locked.is_none() {
            tx.rollback().await?;
            return Ok(None);
        }

        if let Some(limit) = max_visits {
            let current_total = locked_visit_count(&mut tx, short_url_id).await?;
            if current_total >= limit {
                tx.rollback().await?;
                return Ok(None);
            }
        }

        let location_id = match input.visitor.geolocation.as_ref() {
            Some(loc) => Some(insert_visit_location_tx(&mut tx, loc).await?),
            None => None,
        };

        let mut ins_visit = Query::insert();
        ins_visit
            .into_table(Alias::new("visits"))
            .columns([
                Alias::new("referer"),
                Alias::new("date"),
                Alias::new("remote_addr"),
                Alias::new("user_agent"),
                Alias::new("short_url_id"),
                Alias::new("visit_location_id"),
                Alias::new("visited_url"),
                Alias::new("type"),
                Alias::new("potential_bot"),
                Alias::new("redirect_url"),
            ])
            .values_panic([
                Some(input.visitor.referer.clone()).into(),
                visit_date.into(),
                input.visitor.remote_address.clone().into(),
                Some(input.visitor.user_agent.clone()).into(),
                Some(short_url_id).into(),
                location_id.into(),
                Some(input.visitor.visited_url.clone()).into(),
                input.visit_type.as_str().into(),
                input.visitor.potential_bot.into(),
                input.visitor.redirect_url.clone().into(),
            ]);

        let mssql_visit_sql = "INSERT INTO visits (referer, [date], remote_addr, user_agent, short_url_id, visit_location_id, visited_url, [type], potential_bot, redirect_url) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9, @P10)";
        let mssql_visit_params = [
            MssqlParam::OptString(Some(input.visitor.referer.clone())),
            MssqlParam::DateTime(visit_date),
            MssqlParam::OptString(input.visitor.remote_address.clone()),
            MssqlParam::OptString(Some(input.visitor.user_agent.clone())),
            MssqlParam::OptI64(Some(short_url_id)),
            MssqlParam::OptI64(location_id),
            MssqlParam::OptString(Some(input.visitor.visited_url.clone())),
            MssqlParam::String(input.visit_type.as_str().to_string()),
            MssqlParam::Bool(input.visitor.potential_bot),
            MssqlParam::OptString(input.visitor.redirect_url.clone()),
        ];

        let visit_id =
            tx.insert_returning_id(&ins_visit, mssql_visit_sql, &mssql_visit_params).await?;

        upsert_visit_count_tx(&mut tx, Some(short_url_id), input.visitor.potential_bot, slot_id)
            .await?;

        tx.commit().await?;
        Ok(Some(visit_id))
    }

    #[allow(clippy::too_many_lines)]
    pub async fn get_stats(&self, api_key: Option<&ApiKey>) -> DbResult<VisitStats> {
        let driver = self.pool.driver();

        // Non-orphan visits summary from short_url_visits_counts
        let mut non_orphan_stmt = Query::select();
        non_orphan_stmt
            .expr_as(
                cast_as_bigint(driver, Expr::cust("COALESCE(SUM(vc.count), 0)")),
                Alias::new("total_cnt"),
            )
            .expr_as(
                cast_as_bigint(
                    driver,
                    Expr::cust(match driver {
                        DbDriver::Sqlite | DbDriver::Postgres => {
                            "COALESCE(SUM(CASE WHEN vc.potential_bot = false THEN vc.count ELSE 0 END), 0)"
                        }
                        DbDriver::Mysql | DbDriver::Maria => {
                            "COALESCE(SUM(CASE WHEN vc.potential_bot = 0 THEN vc.count ELSE 0 END), 0)"
                        }
                        DbDriver::Mssql => {
                            "COALESCE(SUM(CASE WHEN vc.potential_bot = 0 THEN vc.[count] ELSE 0 END), 0)"
                        }
                    }),
                ),
                Alias::new("non_bots_cnt"),
            )
            .from_as(Alias::new("short_url_visits_counts"), Alias::new("vc"))
            .join_as(
                JoinType::InnerJoin,
                Alias::new("short_urls"),
                Alias::new("s"),
                Expr::col((Alias::new("s"), Alias::new("id")))
                    .equals((Alias::new("vc"), Alias::new("short_url_id"))),
            );

        apply_api_key_scope_sea(&mut non_orphan_stmt, "s", api_key);

        let mut mssql_clauses = Vec::new();
        let mut mssql_params = Vec::new();
        append_api_key_scope_mssql(&mut mssql_clauses, &mut mssql_params, "s", api_key);
        let mssql_where = if mssql_clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", mssql_clauses.join(" AND "))
        };
        let mssql_non_orphan_sql = format!(
            "SELECT CAST(COALESCE(SUM(vc.[count]), 0) AS BIGINT) AS total_cnt, CAST(COALESCE(SUM(CASE WHEN vc.potential_bot = 0 THEN vc.[count] ELSE 0 END), 0) AS BIGINT) AS non_bots_cnt FROM short_url_visits_counts vc INNER JOIN short_urls s ON s.id = vc.short_url_id{mssql_where}"
        );

        let non_orphan_row = self
            .pool
            .select_optional(&non_orphan_stmt, &mssql_non_orphan_sql, &mssql_params)
            .await?;
        let non_orphan_visits = match non_orphan_row {
            Some(r) => {
                let total = u64::try_from(r.get_i64("total_cnt")?.max(0)).unwrap_or(0);
                let non_bots = u64::try_from(r.get_i64("non_bots_cnt")?.max(0)).unwrap_or(0);
                VisitsSummary::from_total_and_non_bots(total, non_bots)
            }
            None => VisitsSummary::empty(),
        };

        let orphan_visits = if api_key.is_some_and(ApiKey::forbids_orphan_visits) {
            VisitsSummary::empty()
        } else {
            let mut orphan_stmt = Query::select();
            orphan_stmt
                .expr_as(
                    cast_as_bigint(driver, Expr::cust("COALESCE(SUM(count), 0)")),
                    Alias::new("total_cnt"),
                )
                .expr_as(
                    cast_as_bigint(
                        driver,
                        Expr::cust(match driver {
                            DbDriver::Sqlite | DbDriver::Postgres => {
                                "COALESCE(SUM(CASE WHEN potential_bot = false THEN count ELSE 0 END), 0)"
                            }
                            DbDriver::Mysql | DbDriver::Maria => {
                                "COALESCE(SUM(CASE WHEN potential_bot = 0 THEN count ELSE 0 END), 0)"
                            }
                            DbDriver::Mssql => {
                                "COALESCE(SUM(CASE WHEN potential_bot = 0 THEN [count] ELSE 0 END), 0)"
                            }
                        }),
                    ),
                    Alias::new("non_bots_cnt"),
                )
                .from(Alias::new("orphan_visits_counts"));

            let mssql_orphan_sql = "SELECT CAST(COALESCE(SUM([count]), 0) AS BIGINT) AS total_cnt, CAST(COALESCE(SUM(CASE WHEN potential_bot = 0 THEN [count] ELSE 0 END), 0) AS BIGINT) AS non_bots_cnt FROM orphan_visits_counts";
            let orphan_row = self.pool.select_optional(&orphan_stmt, mssql_orphan_sql, &[]).await?;
            match orphan_row {
                Some(r) => {
                    let total = u64::try_from(r.get_i64("total_cnt")?.max(0)).unwrap_or(0);
                    let non_bots = u64::try_from(r.get_i64("non_bots_cnt")?.max(0)).unwrap_or(0);
                    VisitsSummary::from_total_and_non_bots(total, non_bots)
                }
                None => VisitsSummary::empty(),
            }
        };

        Ok(VisitStats { non_orphan_visits, orphan_visits })
    }

    pub async fn list_short_url_visits(
        &self,
        identifier: &ShortUrlIdentifier,
        params: &ListVisitsParams,
        api_key: Option<&ApiKey>,
    ) -> DbResult<(Vec<VisitDto>, Pagination)> {
        let short_url = ShortUrlRepo::new(self.pool.clone())
            .find_one(identifier, api_key)
            .await?
            .ok_or_else(|| {
            DbError::Core(CoreError::ShortUrlNotFound {
                short_code: identifier.short_code.clone(),
                domain: identifier.domain.clone(),
            })
        })?;

        let driver = self.pool.driver();
        let mut count_stmt = Query::select();
        count_stmt
            .expr_as(cast_as_bigint(driver, Expr::cust("COUNT(*)")), Alias::new("cnt"))
            .from_as(Alias::new("visits"), Alias::new("v"))
            .and_where(Expr::col((Alias::new("v"), Alias::new("short_url_id"))).eq(short_url.id));

        let mut mssql_params = vec![MssqlParam::I64(short_url.id)];
        let mut mssql_clauses = vec!["v.short_url_id = @P1".to_string()];
        apply_visit_common_filters(&mut count_stmt, &mut mssql_clauses, &mut mssql_params, params);

        let mssql_count_sql = format!(
            "SELECT COUNT_BIG(*) AS cnt FROM visits v WHERE {}",
            mssql_clauses.join(" AND ")
        );
        let total = self.fetch_count(&count_stmt, &mssql_count_sql, &mssql_params).await?;
        let pagination = Pagination::new(params.page, params.items_per_page, total);

        let mut list_stmt = base_visit_select();
        list_stmt
            .and_where(Expr::col((Alias::new("v"), Alias::new("short_url_id"))).eq(short_url.id));
        let mut mssql_list_params = vec![MssqlParam::I64(short_url.id)];
        let mut mssql_list_clauses = vec!["v.short_url_id = @P1".to_string()];
        apply_visit_common_filters(
            &mut list_stmt,
            &mut mssql_list_clauses,
            &mut mssql_list_params,
            params,
        );
        list_stmt.order_by((Alias::new("v"), Alias::new("id")), Order::Desc);

        let mut mssql_list_sql = format!(
            "{} WHERE {} ORDER BY v.id DESC",
            mssql_visit_select_from(),
            mssql_list_clauses.join(" AND ")
        );
        apply_visit_pagination(
            &mut list_stmt,
            &mut mssql_list_sql,
            &mut mssql_list_params,
            params.page,
            params.items_per_page,
        );

        let rows = self.pool.select_all(&list_stmt, &mssql_list_sql, &mssql_list_params).await?;
        let dtos = rows.iter().map(map_visit_dto).collect::<DbResult<Vec<_>>>()?;
        Ok((dtos, pagination))
    }

    #[allow(clippy::too_many_lines)]
    pub async fn list_tag_visits(
        &self,
        tag: &str,
        params: &ListVisitsParams,
        api_key: Option<&ApiKey>,
    ) -> DbResult<(Vec<VisitDto>, Pagination)> {
        let norm_tag = normalize_tag(tag);
        if !TagRepo::new(self.pool.clone()).exists(&norm_tag, api_key).await? {
            return Err(DbError::Core(CoreError::TagNotFound(tag.to_string())));
        }

        let driver = self.pool.driver();
        let build_base = |stmt: &mut SelectStatement,
                          clauses: &mut Vec<String>,
                          m_params: &mut Vec<MssqlParam>| {
            stmt.join_as(
                JoinType::InnerJoin,
                Alias::new("short_urls"),
                Alias::new("s"),
                Expr::col((Alias::new("s"), Alias::new("id")))
                    .equals((Alias::new("v"), Alias::new("short_url_id"))),
            )
            .join_as(
                JoinType::InnerJoin,
                Alias::new("short_urls_in_tags"),
                Alias::new("sit"),
                Expr::col((Alias::new("sit"), Alias::new("short_url_id")))
                    .equals((Alias::new("s"), Alias::new("id"))),
            )
            .join_as(
                JoinType::InnerJoin,
                Alias::new("tags"),
                Alias::new("t"),
                Expr::col((Alias::new("t"), Alias::new("id")))
                    .equals((Alias::new("sit"), Alias::new("tag_id"))),
            )
            .and_where(Expr::col((Alias::new("t"), Alias::new("name"))).eq(norm_tag.as_str()));

            m_params.push(MssqlParam::String(norm_tag.clone()));
            clauses.push(format!("t.[name] = @P{}", m_params.len()));

            if let Some(ref dom) = params.domain {
                if dom == DEFAULT_AUTHORITY {
                    stmt.and_where(Expr::col((Alias::new("s"), Alias::new("domain_id"))).is_null());
                    clauses.push("s.domain_id IS NULL".to_string());
                } else {
                    stmt.join_as(
                        JoinType::InnerJoin,
                        Alias::new("domains"),
                        Alias::new("d"),
                        Expr::col((Alias::new("d"), Alias::new("id")))
                            .equals((Alias::new("s"), Alias::new("domain_id"))),
                    )
                    .and_where(
                        Expr::col((Alias::new("d"), Alias::new("authority"))).eq(dom.as_str()),
                    );
                    m_params.push(MssqlParam::String(dom.clone()));
                    clauses.push(format!("d.authority = @P{}", m_params.len()));
                }
            }

            apply_visit_common_filters(stmt, clauses, m_params, params);
            apply_api_key_scope_sea(stmt, "s", api_key);
            append_api_key_scope_mssql(clauses, m_params, "s", api_key);
        };

        let mut count_stmt = Query::select();
        count_stmt
            .expr_as(cast_as_bigint(driver, Expr::cust("COUNT(*)")), Alias::new("cnt"))
            .from_as(Alias::new("visits"), Alias::new("v"));
        let mut mssql_clauses = Vec::new();
        let mut mssql_params = Vec::new();
        build_base(&mut count_stmt, &mut mssql_clauses, &mut mssql_params);

        let domain_join_mssql = if params.domain.as_deref().is_some_and(|d| d != DEFAULT_AUTHORITY)
        {
            " INNER JOIN domains d ON d.id = s.domain_id"
        } else {
            ""
        };
        let mssql_count_sql = format!(
            "SELECT COUNT_BIG(*) AS cnt FROM visits v INNER JOIN short_urls s ON s.id = v.short_url_id INNER JOIN short_urls_in_tags sit ON sit.short_url_id = s.id INNER JOIN tags t ON t.id = sit.tag_id{domain_join_mssql} WHERE {}",
            mssql_clauses.join(" AND ")
        );
        let total = self.fetch_count(&count_stmt, &mssql_count_sql, &mssql_params).await?;
        let pagination = Pagination::new(params.page, params.items_per_page, total);

        let mut list_stmt = base_visit_select();
        let mut mssql_list_clauses = Vec::new();
        let mut mssql_list_params = Vec::new();
        build_base(&mut list_stmt, &mut mssql_list_clauses, &mut mssql_list_params);
        list_stmt.order_by((Alias::new("v"), Alias::new("id")), Order::Desc);

        let mut mssql_list_sql = format!(
            "{} INNER JOIN short_urls s ON s.id = v.short_url_id INNER JOIN short_urls_in_tags sit ON sit.short_url_id = s.id INNER JOIN tags t ON t.id = sit.tag_id{domain_join_mssql} WHERE {} ORDER BY v.id DESC",
            mssql_visit_select_from(),
            mssql_list_clauses.join(" AND ")
        );
        apply_visit_pagination(
            &mut list_stmt,
            &mut mssql_list_sql,
            &mut mssql_list_params,
            params.page,
            params.items_per_page,
        );

        let rows = self.pool.select_all(&list_stmt, &mssql_list_sql, &mssql_list_params).await?;
        let dtos = rows.iter().map(map_visit_dto).collect::<DbResult<Vec<_>>>()?;
        Ok((dtos, pagination))
    }

    pub async fn list_domain_visits(
        &self,
        domain: &str,
        params: &ListVisitsParams,
        api_key: Option<&ApiKey>,
    ) -> DbResult<(Vec<VisitDto>, Pagination)> {
        if domain != DEFAULT_AUTHORITY
            && !DomainRepo::new(self.pool.clone()).exists(domain, api_key).await?
        {
            return Err(DbError::Core(CoreError::DomainNotFoundByAuthority(domain.to_string())));
        }

        let driver = self.pool.driver();
        let build_base = |stmt: &mut SelectStatement,
                          clauses: &mut Vec<String>,
                          m_params: &mut Vec<MssqlParam>| {
            stmt.join_as(
                JoinType::InnerJoin,
                Alias::new("short_urls"),
                Alias::new("s"),
                Expr::col((Alias::new("s"), Alias::new("id")))
                    .equals((Alias::new("v"), Alias::new("short_url_id"))),
            );

            if domain == DEFAULT_AUTHORITY {
                stmt.and_where(Expr::col((Alias::new("s"), Alias::new("domain_id"))).is_null());
                clauses.push("s.domain_id IS NULL".to_string());
            } else {
                stmt.join_as(
                    JoinType::InnerJoin,
                    Alias::new("domains"),
                    Alias::new("d"),
                    Expr::col((Alias::new("d"), Alias::new("id")))
                        .equals((Alias::new("s"), Alias::new("domain_id"))),
                )
                .and_where(Expr::col((Alias::new("d"), Alias::new("authority"))).eq(domain));
                m_params.push(MssqlParam::String(domain.to_string()));
                clauses.push(format!("d.authority = @P{}", m_params.len()));
            }

            apply_visit_common_filters(stmt, clauses, m_params, params);
            apply_api_key_scope_sea(stmt, "s", api_key);
            append_api_key_scope_mssql(clauses, m_params, "s", api_key);
        };

        let domain_join_mssql = if domain == DEFAULT_AUTHORITY {
            ""
        } else {
            " INNER JOIN domains d ON d.id = s.domain_id"
        };

        let mut count_stmt = Query::select();
        count_stmt
            .expr_as(cast_as_bigint(driver, Expr::cust("COUNT(*)")), Alias::new("cnt"))
            .from_as(Alias::new("visits"), Alias::new("v"));
        let mut mssql_clauses = Vec::new();
        let mut mssql_params = Vec::new();
        build_base(&mut count_stmt, &mut mssql_clauses, &mut mssql_params);

        let mssql_count_sql = format!(
            "SELECT COUNT_BIG(*) AS cnt FROM visits v INNER JOIN short_urls s ON s.id = v.short_url_id{domain_join_mssql} WHERE {}",
            mssql_clauses.join(" AND ")
        );
        let total = self.fetch_count(&count_stmt, &mssql_count_sql, &mssql_params).await?;
        let pagination = Pagination::new(params.page, params.items_per_page, total);

        let mut list_stmt = base_visit_select();
        let mut mssql_list_clauses = Vec::new();
        let mut mssql_list_params = Vec::new();
        build_base(&mut list_stmt, &mut mssql_list_clauses, &mut mssql_list_params);
        list_stmt.order_by((Alias::new("v"), Alias::new("id")), Order::Desc);

        let mut mssql_list_sql = format!(
            "{} INNER JOIN short_urls s ON s.id = v.short_url_id{domain_join_mssql} WHERE {} ORDER BY v.id DESC",
            mssql_visit_select_from(),
            mssql_list_clauses.join(" AND ")
        );
        apply_visit_pagination(
            &mut list_stmt,
            &mut mssql_list_sql,
            &mut mssql_list_params,
            params.page,
            params.items_per_page,
        );

        let rows = self.pool.select_all(&list_stmt, &mssql_list_sql, &mssql_list_params).await?;
        let dtos = rows.iter().map(map_visit_dto).collect::<DbResult<Vec<_>>>()?;
        Ok((dtos, pagination))
    }

    pub async fn list_orphan_visits(
        &self,
        params: &ListOrphanVisitsParams,
        default_domain: &str,
        api_key: Option<&ApiKey>,
    ) -> DbResult<(Vec<OrphanVisitDto>, Pagination)> {
        if api_key.is_some_and(ApiKey::forbids_orphan_visits) {
            return Ok((
                Vec::new(),
                Pagination::new(params.base.page, params.base.items_per_page, 0),
            ));
        }

        let driver = self.pool.driver();
        let build_filters = |stmt: &mut SelectStatement,
                             clauses: &mut Vec<String>,
                             m_params: &mut Vec<MssqlParam>| {
            stmt.and_where(Expr::col((Alias::new("v"), Alias::new("short_url_id"))).is_null());
            clauses.push("v.short_url_id IS NULL".to_string());

            if let Some(orphan_type) = params.orphan_type {
                let type_str = orphan_type.as_str();
                stmt.and_where(Expr::col((Alias::new("v"), Alias::new("type"))).eq(type_str));
                m_params.push(MssqlParam::String(type_str.to_string()));
                clauses.push(format!("v.[type] = @P{}", m_params.len()));
            }

            if let Some(ref raw_dom) = params.base.domain {
                let eff_dom =
                    if raw_dom == DEFAULT_AUTHORITY { default_domain } else { raw_dom.as_str() };
                if !eff_dom.is_empty() {
                    let escaped = escape_like_pattern(eff_dom);
                    let host = escaped.trim_matches('%');
                    let mut cond = sea_query::Cond::any();
                    let mut predicates = Vec::new();
                    for scheme in ["http", "https"] {
                        for suffix in ["", "/%", "?%"] {
                            let pattern = format!("{scheme}://{host}{suffix}");
                            cond = cond.add(
                                Func::lower(Expr::cust("COALESCE(v.visited_url, '')"))
                                    .like(LikeExpr::new(pattern.clone()).escape('\\')),
                            );
                            m_params.push(MssqlParam::String(pattern));
                            predicates.push(format!(
                                r"LOWER(v.visited_url) LIKE @P{} ESCAPE '\'",
                                m_params.len()
                            ));
                        }
                    }
                    stmt.cond_where(cond);
                    clauses.push(format!("({})", predicates.join(" OR ")));
                }
            }

            apply_visit_common_filters(stmt, clauses, m_params, &params.base);
        };

        let mut count_stmt = Query::select();
        count_stmt
            .expr_as(cast_as_bigint(driver, Expr::cust("COUNT(*)")), Alias::new("cnt"))
            .from_as(Alias::new("visits"), Alias::new("v"));
        let mut mssql_clauses = Vec::new();
        let mut mssql_params = Vec::new();
        build_filters(&mut count_stmt, &mut mssql_clauses, &mut mssql_params);

        let mssql_count_sql = format!(
            "SELECT COUNT_BIG(*) AS cnt FROM visits v WHERE {}",
            mssql_clauses.join(" AND ")
        );
        let total = self.fetch_count(&count_stmt, &mssql_count_sql, &mssql_params).await?;
        let pagination = Pagination::new(params.base.page, params.base.items_per_page, total);

        let mut list_stmt = base_visit_select();
        let mut mssql_list_clauses = Vec::new();
        let mut mssql_list_params = Vec::new();
        build_filters(&mut list_stmt, &mut mssql_list_clauses, &mut mssql_list_params);
        list_stmt.order_by((Alias::new("v"), Alias::new("id")), Order::Desc);

        let mut mssql_list_sql = format!(
            "{} WHERE {} ORDER BY v.id DESC",
            mssql_visit_select_from(),
            mssql_list_clauses.join(" AND ")
        );
        apply_visit_pagination(
            &mut list_stmt,
            &mut mssql_list_sql,
            &mut mssql_list_params,
            params.base.page,
            params.base.items_per_page,
        );

        let rows = self.pool.select_all(&list_stmt, &mssql_list_sql, &mssql_list_params).await?;
        let dtos = rows.iter().map(map_orphan_visit_dto).collect::<DbResult<Vec<_>>>()?;
        Ok((dtos, pagination))
    }

    pub async fn list_non_orphan_visits(
        &self,
        params: &ListVisitsParams,
        api_key: Option<&ApiKey>,
    ) -> DbResult<(Vec<VisitDto>, Pagination)> {
        let driver = self.pool.driver();
        let needs_short_url_join = params.domain.is_some()
            || api_key.is_some_and(|k| {
                !k.is_admin() && (k.is_authored_only() || k.domain_role_scope().is_some())
            });

        let build_filters = |stmt: &mut SelectStatement,
                             clauses: &mut Vec<String>,
                             m_params: &mut Vec<MssqlParam>| {
            stmt.and_where(Expr::col((Alias::new("v"), Alias::new("short_url_id"))).is_not_null());
            clauses.push("v.short_url_id IS NOT NULL".to_string());

            if needs_short_url_join {
                stmt.join_as(
                    JoinType::InnerJoin,
                    Alias::new("short_urls"),
                    Alias::new("s"),
                    Expr::col((Alias::new("s"), Alias::new("id")))
                        .equals((Alias::new("v"), Alias::new("short_url_id"))),
                );
            }

            if let Some(ref dom) = params.domain {
                if dom == DEFAULT_AUTHORITY {
                    stmt.and_where(Expr::col((Alias::new("s"), Alias::new("domain_id"))).is_null());
                    clauses.push("s.domain_id IS NULL".to_string());
                } else {
                    stmt.join_as(
                        JoinType::InnerJoin,
                        Alias::new("domains"),
                        Alias::new("d"),
                        Expr::col((Alias::new("d"), Alias::new("id")))
                            .equals((Alias::new("s"), Alias::new("domain_id"))),
                    )
                    .and_where(
                        Expr::col((Alias::new("d"), Alias::new("authority"))).eq(dom.as_str()),
                    );
                    m_params.push(MssqlParam::String(dom.clone()));
                    clauses.push(format!("d.authority = @P{}", m_params.len()));
                }
            }

            apply_visit_common_filters(stmt, clauses, m_params, params);
            if needs_short_url_join {
                apply_api_key_scope_sea(stmt, "s", api_key);
                append_api_key_scope_mssql(clauses, m_params, "s", api_key);
            }
        };

        let mut joins_mssql = String::new();
        if needs_short_url_join {
            joins_mssql.push_str(" INNER JOIN short_urls s ON s.id = v.short_url_id");
            if params.domain.as_deref().is_some_and(|d| d != DEFAULT_AUTHORITY) {
                joins_mssql.push_str(" INNER JOIN domains d ON d.id = s.domain_id");
            }
        }

        let mut count_stmt = Query::select();
        count_stmt
            .expr_as(cast_as_bigint(driver, Expr::cust("COUNT(*)")), Alias::new("cnt"))
            .from_as(Alias::new("visits"), Alias::new("v"));
        let mut mssql_clauses = Vec::new();
        let mut mssql_params = Vec::new();
        build_filters(&mut count_stmt, &mut mssql_clauses, &mut mssql_params);

        let mssql_count_sql = format!(
            "SELECT COUNT_BIG(*) AS cnt FROM visits v{joins_mssql} WHERE {}",
            mssql_clauses.join(" AND ")
        );
        let total = self.fetch_count(&count_stmt, &mssql_count_sql, &mssql_params).await?;
        let pagination = Pagination::new(params.page, params.items_per_page, total);

        let mut list_stmt = base_visit_select();
        let mut mssql_list_clauses = Vec::new();
        let mut mssql_list_params = Vec::new();
        build_filters(&mut list_stmt, &mut mssql_list_clauses, &mut mssql_list_params);
        list_stmt.order_by((Alias::new("v"), Alias::new("id")), Order::Desc);

        let mut mssql_list_sql = format!(
            "{}{joins_mssql} WHERE {} ORDER BY v.id DESC",
            mssql_visit_select_from(),
            mssql_list_clauses.join(" AND ")
        );
        apply_visit_pagination(
            &mut list_stmt,
            &mut mssql_list_sql,
            &mut mssql_list_params,
            params.page,
            params.items_per_page,
        );

        let rows = self.pool.select_all(&list_stmt, &mssql_list_sql, &mssql_list_params).await?;
        let dtos = rows.iter().map(map_visit_dto).collect::<DbResult<Vec<_>>>()?;
        Ok((dtos, pagination))
    }

    pub async fn delete_short_url_visits(
        &self,
        identifier: &ShortUrlIdentifier,
        api_key: Option<&ApiKey>,
    ) -> DbResult<u64> {
        let short_url = ShortUrlRepo::new(self.pool.clone())
            .find_one(identifier, api_key)
            .await?
            .ok_or_else(|| {
            DbError::Core(CoreError::ShortUrlNotFound {
                short_code: identifier.short_code.clone(),
                domain: identifier.domain.clone(),
            })
        })?;

        let mut tx = self.pool.begin_tx().await?;

        tx.lock_link(Some(short_url.id)).await?;
        let mut del_counts = Query::delete();
        del_counts
            .from_table(Alias::new("short_url_visits_counts"))
            .and_where(Expr::col(Alias::new("short_url_id")).eq(short_url.id));
        tx.delete(
            &del_counts,
            "DELETE FROM short_url_visits_counts WHERE short_url_id = @P1",
            &[MssqlParam::I64(short_url.id)],
        )
        .await?;

        let mut del_visits = Query::delete();
        del_visits
            .from_table(Alias::new("visits"))
            .and_where(Expr::col(Alias::new("short_url_id")).eq(short_url.id));
        let deleted = tx
            .delete(
                &del_visits,
                "DELETE FROM visits WHERE short_url_id = @P1",
                &[MssqlParam::I64(short_url.id)],
            )
            .await?;

        tx.prune_locations().await?;
        tx.commit().await?;
        Ok(deleted)
    }

    pub async fn delete_orphan_visits(&self) -> DbResult<u64> {
        let mut tx = self.pool.begin_tx().await?;

        tx.lock_link(None).await?;
        let mut del_counts = Query::delete();
        del_counts.from_table(Alias::new("orphan_visits_counts"));
        tx.delete(&del_counts, "DELETE FROM orphan_visits_counts", &[]).await?;

        let mut del_visits = Query::delete();
        del_visits
            .from_table(Alias::new("visits"))
            .and_where(Expr::col(Alias::new("short_url_id")).is_null());
        let deleted =
            tx.delete(&del_visits, "DELETE FROM visits WHERE short_url_id IS NULL", &[]).await?;

        tx.prune_locations().await?;
        tx.commit().await?;
        Ok(deleted)
    }

    /// Backfill in bounded pages, marking unresolvable addresses for explicit retries.
    pub async fn locate_unlocated_visits(
        &self,
        retry: bool,
        all: bool,
        resolve: impl Fn(&str) -> Option<VisitLocationDto>,
    ) -> DbResult<(u64, u64)> {
        let empty = VisitLocationDto { is_empty: true, ..Default::default() };
        let (mut after_id, mut located, mut ignored) = (0, 0, 0);
        loop {
            let batch = self.find_unlocated_visits(retry, all, after_id, 500).await?;
            if batch.is_empty() {
                return Ok((located, ignored));
            }
            for visit in batch {
                after_id = visit.id;
                let location = visit
                    .remote_addr
                    .as_deref()
                    .map(str::trim)
                    .filter(|ip| {
                        !matches!(
                            *ip,
                            "" | shlink_core::LOCALHOST_IPV4 | shlink_core::LOCALHOST_IPV6
                        )
                    })
                    .and_then(&resolve);
                if location.is_some() {
                    located += 1;
                } else {
                    ignored += 1;
                }
                self.set_visit_location(visit.id, location.as_ref().unwrap_or(&empty)).await?;
            }
        }
    }

    pub async fn find_unlocated_visits(
        &self,
        retry: bool,
        all: bool,
        after_id: i64,
        limit: usize,
    ) -> DbResult<Vec<UnlocatedVisit>> {
        let row_limit = u64::try_from(limit.max(1)).unwrap_or(1000);
        let mssql_limit = i64::try_from(row_limit).unwrap_or(1000);

        let mut stmt = Query::select();
        stmt.column((Alias::new("v"), Alias::new("id")))
            .column((Alias::new("v"), Alias::new("remote_addr")))
            .column((Alias::new("v"), Alias::new("date")))
            .from_as(Alias::new("visits"), Alias::new("v"))
            .and_where(Expr::col((Alias::new("v"), Alias::new("id"))).gt(after_id))
            .order_by((Alias::new("v"), Alias::new("id")), Order::Asc)
            .limit(row_limit);

        let mssql_params = vec![MssqlParam::I64(mssql_limit), MssqlParam::I64(after_id)];
        let mssql_sql = if all {
            "SELECT TOP (@P1) v.id, v.remote_addr, v.[date] FROM visits v WHERE v.id > @P2 ORDER BY v.id ASC".to_string()
        } else if retry {
            stmt.join_as(
                JoinType::LeftJoin,
                Alias::new("visit_locations"),
                Alias::new("vl"),
                Expr::col((Alias::new("vl"), Alias::new("id")))
                    .equals((Alias::new("v"), Alias::new("visit_location_id"))),
            )
            .and_where(
                Expr::col((Alias::new("v"), Alias::new("visit_location_id")))
                    .is_null()
                    .or(Expr::col((Alias::new("vl"), Alias::new("is_empty"))).eq(true)),
            );
            "SELECT TOP (@P1) v.id, v.remote_addr, v.[date] FROM visits v LEFT JOIN visit_locations vl ON vl.id = v.visit_location_id WHERE v.id > @P2 AND (v.visit_location_id IS NULL OR vl.is_empty = 1) ORDER BY v.id ASC".to_string()
        } else {
            stmt.and_where(Expr::col((Alias::new("v"), Alias::new("visit_location_id"))).is_null());
            "SELECT TOP (@P1) v.id, v.remote_addr, v.[date] FROM visits v WHERE v.id > @P2 AND v.visit_location_id IS NULL ORDER BY v.id ASC".to_string()
        };

        let _ = &mssql_params;
        let rows = self.pool.select_all(&stmt, &mssql_sql, &mssql_params).await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(UnlocatedVisit {
                id: row.get_i64("id")?,
                remote_addr: row.get_opt_string("remote_addr")?,
                date: row.get_dt("date")?,
            });
        }
        Ok(out)
    }

    pub async fn set_visit_location(
        &self,
        visit_id: i64,
        location: &VisitLocationDto,
    ) -> DbResult<()> {
        let mut tx = self.pool.begin_tx().await?;
        let mut current = Query::select();
        current
            .column(Alias::new("visit_location_id"))
            .from(Alias::new("visits"))
            .and_where(Expr::col(Alias::new("id")).eq(visit_id));
        if tx.driver() != DbDriver::Sqlite {
            current.lock_exclusive();
        }
        let Some(row) = tx
            .select_optional(
                &current,
                "SELECT visit_location_id FROM visits WITH (UPDLOCK,HOLDLOCK) WHERE id=@P1",
                &[MssqlParam::I64(visit_id)],
            )
            .await?
        else {
            return tx.commit().await;
        };
        let old = row.get_opt_i64("visit_location_id")?;
        let loc_id = insert_visit_location_tx(&mut tx, location).await?;

        let mut upd = Query::update();
        upd.table(Alias::new("visits"))
            .value(Alias::new("visit_location_id"), loc_id)
            .and_where(Expr::col(Alias::new("id")).eq(visit_id));
        tx.update(
            &upd,
            "UPDATE visits SET visit_location_id = @P1 WHERE id = @P2",
            &[MssqlParam::I64(loc_id), MssqlParam::I64(visit_id)],
        )
        .await?;

        if let Some(id) = old {
            let mut delete = Query::delete();
            delete.from_table(Alias::new("visit_locations")).and_where(Expr::col(Alias::new("id")).eq(id)).and_where(Expr::cust("NOT EXISTS (SELECT 1 FROM visits WHERE visits.visit_location_id=visit_locations.id)"));
            tx.delete(&delete,"DELETE FROM visit_locations WHERE id=@P1 AND NOT EXISTS (SELECT 1 FROM visits WHERE visits.visit_location_id=visit_locations.id)",&[MssqlParam::I64(id)]).await?;
        }
        tx.commit().await
    }

    pub async fn iterate_visits_in_range(
        &self,
        range: &DateRange,
        after_id: i64,
        limit: usize,
    ) -> DbResult<Vec<VisitWithContext>> {
        let row_limit = u64::try_from(limit.max(1)).unwrap_or(1000);
        let mssql_limit = i64::try_from(row_limit).unwrap_or(1000);

        let mut stmt = base_visit_select();
        stmt.column((Alias::new("v"), Alias::new("remote_addr")))
            .column((Alias::new("s"), Alias::new("short_code")))
            .expr_as(
                Expr::col((Alias::new("d"), Alias::new("authority"))),
                Alias::new("domain_authority"),
            )
            .join_as(
                JoinType::LeftJoin,
                Alias::new("short_urls"),
                Alias::new("s"),
                Expr::col((Alias::new("s"), Alias::new("id")))
                    .equals((Alias::new("v"), Alias::new("short_url_id"))),
            )
            .join_as(
                JoinType::LeftJoin,
                Alias::new("domains"),
                Alias::new("d"),
                Expr::col((Alias::new("d"), Alias::new("id")))
                    .equals((Alias::new("s"), Alias::new("domain_id"))),
            )
            .and_where(Expr::col((Alias::new("v"), Alias::new("id"))).gt(after_id))
            .order_by((Alias::new("v"), Alias::new("id")), Order::Asc)
            .limit(row_limit);

        let mut mssql_params = vec![MssqlParam::I64(mssql_limit), MssqlParam::I64(after_id)];
        let mut mssql_clauses = vec!["v.id > @P2".to_string()];

        if let Some(start) = range.start_date {
            let n = to_naive_utc(start);
            stmt.and_where(Expr::col((Alias::new("v"), Alias::new("date"))).gte(n));
            mssql_params.push(MssqlParam::DateTime(n));
            mssql_clauses.push(format!("v.[date] >= @P{}", mssql_params.len()));
        }
        if let Some(end) = range.end_date {
            let n = to_naive_utc(end);
            stmt.and_where(Expr::col((Alias::new("v"), Alias::new("date"))).lte(n));
            mssql_params.push(MssqlParam::DateTime(n));
            mssql_clauses.push(format!("v.[date] <= @P{}", mssql_params.len()));
        }

        let mssql_sql = format!(
            "SELECT TOP (@P1) v.id, v.referer, v.[date], v.user_agent, v.visit_location_id, v.potential_bot, v.visited_url, v.redirect_url, v.[type], v.remote_addr, s.short_code, d.authority AS domain_authority, vl.country_code, vl.country_name, vl.region_name, vl.city_name, vl.timezone, vl.lat, vl.lon, vl.is_empty FROM visits v LEFT JOIN visit_locations vl ON vl.id = v.visit_location_id LEFT JOIN short_urls s ON s.id = v.short_url_id LEFT JOIN domains d ON d.id = s.domain_id WHERE {} ORDER BY v.id ASC",
            mssql_clauses.join(" AND ")
        );

        let rows = self.pool.select_all(&stmt, &mssql_sql, &mssql_params).await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let id = row.get_i64("id")?;
            let visit = map_visit_dto(&row)?;
            let type_raw = row.get_string("type")?;
            let visit_type = VisitType::from_str_opt(&type_raw).unwrap_or(VisitType::ValidShortUrl);
            out.push(VisitWithContext {
                id,
                visit,
                visit_type,
                remote_addr: row.get_opt_string("remote_addr")?,
                short_code: row.get_opt_string("short_code")?,
                domain: row.get_opt_string("domain_authority")?,
            });
        }
        Ok(out)
    }

    async fn fetch_count(
        &self,
        stmt: &SelectStatement,
        mssql_sql: &str,
        mssql_params: &[MssqlParam],
    ) -> DbResult<u64> {
        let row = self.pool.select_optional(stmt, mssql_sql, mssql_params).await?;
        match row {
            Some(r) => Ok(u64::try_from(r.get_i64("cnt")?.max(0)).unwrap_or(0)),
            None => Ok(0),
        }
    }
}

async fn locked_visit_count(tx: &mut DbTx<'_>, short_url_id: i64) -> DbResult<u64> {
    let mut sum_stmt = Query::select();
    sum_stmt
        .expr_as(
            cast_as_bigint(tx.driver(), Expr::cust("COALESCE(SUM(count), 0)")),
            Alias::new("total_cnt"),
        )
        .from(Alias::new("short_url_visits_counts"))
        .and_where(Expr::col(Alias::new("short_url_id")).eq(short_url_id));
    let sum_row = tx
                .select_optional(
                    &sum_stmt,
                    "SELECT CAST(COALESCE(SUM([count]), 0) AS BIGINT) AS total_cnt FROM short_url_visits_counts WHERE short_url_id = @P1",
                    &[MssqlParam::I64(short_url_id)],
                )
                .await?;
    let current_total = match sum_row {
        Some(r) => u64::try_from(r.get_i64("total_cnt")?.max(0)).unwrap_or(0),
        None => 0,
    };
    Ok(current_total)
}

async fn insert_visit_location_tx(tx: &mut DbTx<'_>, loc: &VisitLocationDto) -> DbResult<i64> {
    let mut ins_loc = Query::insert();
    ins_loc
        .into_table(Alias::new("visit_locations"))
        .columns([
            Alias::new("country_code"),
            Alias::new("country_name"),
            Alias::new("region_name"),
            Alias::new("city_name"),
            Alias::new("timezone"),
            Alias::new("lat"),
            Alias::new("lon"),
            Alias::new("is_empty"),
        ])
        .values_panic([
            Some(loc.country_code.clone()).into(),
            Some(loc.country_name.clone()).into(),
            Some(loc.region_name.clone()).into(),
            Some(loc.city_name.clone()).into(),
            Some(loc.timezone.clone()).into(),
            loc.latitude.into(),
            loc.longitude.into(),
            loc.is_empty.into(),
        ]);

    let mssql_sql = "INSERT INTO visit_locations (country_code, country_name, region_name, city_name, timezone, lat, lon, is_empty) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8)";
    let mssql_params = [
        MssqlParam::OptString(Some(loc.country_code.clone())),
        MssqlParam::OptString(Some(loc.country_name.clone())),
        MssqlParam::OptString(Some(loc.region_name.clone())),
        MssqlParam::OptString(Some(loc.city_name.clone())),
        MssqlParam::OptString(Some(loc.timezone.clone())),
        MssqlParam::F64(loc.latitude),
        MssqlParam::F64(loc.longitude),
        MssqlParam::Bool(loc.is_empty),
    ];

    tx.insert_returning_id(&ins_loc, mssql_sql, &mssql_params).await
}

#[allow(clippy::too_many_lines)]
async fn upsert_visit_count_tx(
    tx: &mut DbTx<'_>,
    short_url_id: Option<i64>,
    potential_bot: bool,
    slot_id: i32,
) -> DbResult<()> {
    upsert_visit_count_by_tx(tx, short_url_id, potential_bot, slot_id, 1).await
}

#[allow(clippy::too_many_lines)]
async fn upsert_visit_count_by_tx(
    tx: &mut DbTx<'_>,
    short_url_id: Option<i64>,
    potential_bot: bool,
    slot_id: i32,
    delta: i64,
) -> DbResult<()> {
    if delta <= 0 {
        return Ok(());
    }
    match (tx, short_url_id) {
        (DbTx::Sqlite { tx: t, .. }, Some(su_id)) => {
            sqlx::query(
                "INSERT INTO short_url_visits_counts (short_url_id, potential_bot, slot_id, count)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT (short_url_id, potential_bot, slot_id)
                 DO UPDATE SET count = short_url_visits_counts.count + excluded.count",
            )
            .bind(su_id)
            .bind(potential_bot)
            .bind(slot_id)
            .bind(delta)
            .execute(&mut **t)
            .await?;
        }
        (DbTx::Sqlite { tx: t, .. }, None) => {
            sqlx::query(
                "INSERT INTO orphan_visits_counts (potential_bot, slot_id, count)
                 VALUES (?, ?, ?)
                 ON CONFLICT (potential_bot, slot_id)
                 DO UPDATE SET count = orphan_visits_counts.count + excluded.count",
            )
            .bind(potential_bot)
            .bind(slot_id)
            .bind(delta)
            .execute(&mut **t)
            .await?;
        }
        (DbTx::Postgres(t), Some(su_id)) => {
            sqlx::query(
                "INSERT INTO short_url_visits_counts (short_url_id, potential_bot, slot_id, count)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (short_url_id, potential_bot, slot_id)
                 DO UPDATE SET count = short_url_visits_counts.count + EXCLUDED.count",
            )
            .bind(su_id)
            .bind(potential_bot)
            .bind(slot_id)
            .bind(delta)
            .execute(&mut **t)
            .await?;
        }
        (DbTx::Postgres(t), None) => {
            sqlx::query(
                "INSERT INTO orphan_visits_counts (potential_bot, slot_id, count)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (potential_bot, slot_id)
                 DO UPDATE SET count = orphan_visits_counts.count + EXCLUDED.count",
            )
            .bind(potential_bot)
            .bind(slot_id)
            .bind(delta)
            .execute(&mut **t)
            .await?;
        }
        (DbTx::Mysql(t), Some(su_id)) => {
            sqlx::query(
                "INSERT INTO short_url_visits_counts (short_url_id, potential_bot, slot_id, count)
                 VALUES (?, ?, ?, ?)
                 ON DUPLICATE KEY UPDATE count = count + VALUES(count)",
            )
            .bind(su_id)
            .bind(potential_bot)
            .bind(slot_id)
            .bind(delta)
            .execute(&mut **t)
            .await?;
        }
        (DbTx::Mysql(t), None) => {
            sqlx::query(
                "INSERT INTO orphan_visits_counts (potential_bot, slot_id, count)
                 VALUES (?, ?, ?)
                 ON DUPLICATE KEY UPDATE count = count + VALUES(count)",
            )
            .bind(potential_bot)
            .bind(slot_id)
            .bind(delta)
            .execute(&mut **t)
            .await?;
        }
        (DbTx::Mssql(conn), Some(su_id)) => {
            let sql = "MERGE INTO short_url_visits_counts WITH (HOLDLOCK) AS target
                USING (SELECT @P1 AS short_url_id, @P2 AS potential_bot, @P3 AS slot_id, @P4 AS delta) AS src
                ON target.short_url_id = src.short_url_id
                   AND target.potential_bot = src.potential_bot
                   AND target.slot_id = src.slot_id
                WHEN MATCHED THEN UPDATE SET target.[count] = target.[count] + src.delta
                WHEN NOT MATCHED THEN INSERT (short_url_id, potential_bot, slot_id, [count])
                    VALUES (src.short_url_id, src.potential_bot, src.slot_id, src.delta);";
            mssql_execute(
                conn,
                sql,
                &[
                    MssqlParam::I64(su_id),
                    MssqlParam::Bool(potential_bot),
                    MssqlParam::I32(slot_id),
                    MssqlParam::I64(delta),
                ],
            )
            .await?;
        }
        (DbTx::Mssql(conn), None) => {
            let sql = "MERGE INTO orphan_visits_counts WITH (HOLDLOCK) AS target
                USING (SELECT @P1 AS potential_bot, @P2 AS slot_id, @P3 AS delta) AS src
                ON target.potential_bot = src.potential_bot
                   AND target.slot_id = src.slot_id
                WHEN MATCHED THEN UPDATE SET target.[count] = target.[count] + src.delta
                WHEN NOT MATCHED THEN INSERT (potential_bot, slot_id, [count])
                    VALUES (src.potential_bot, src.slot_id, src.delta);";
            mssql_execute(
                conn,
                sql,
                &[
                    MssqlParam::Bool(potential_bot),
                    MssqlParam::I32(slot_id),
                    MssqlParam::I64(delta),
                ],
            )
            .await?;
        }
    }
    Ok(())
}

fn base_visit_select() -> SelectStatement {
    let mut stmt = Query::select();
    stmt.column((Alias::new("v"), Alias::new("id")))
        .column((Alias::new("v"), Alias::new("referer")))
        .column((Alias::new("v"), Alias::new("date")))
        .column((Alias::new("v"), Alias::new("user_agent")))
        .column((Alias::new("v"), Alias::new("visit_location_id")))
        .column((Alias::new("v"), Alias::new("potential_bot")))
        .column((Alias::new("v"), Alias::new("visited_url")))
        .column((Alias::new("v"), Alias::new("redirect_url")))
        .column((Alias::new("v"), Alias::new("type")))
        .column((Alias::new("vl"), Alias::new("country_code")))
        .column((Alias::new("vl"), Alias::new("country_name")))
        .column((Alias::new("vl"), Alias::new("region_name")))
        .column((Alias::new("vl"), Alias::new("city_name")))
        .column((Alias::new("vl"), Alias::new("timezone")))
        .column((Alias::new("vl"), Alias::new("lat")))
        .column((Alias::new("vl"), Alias::new("lon")))
        .column((Alias::new("vl"), Alias::new("is_empty")))
        .from_as(Alias::new("visits"), Alias::new("v"))
        .join_as(
            JoinType::LeftJoin,
            Alias::new("visit_locations"),
            Alias::new("vl"),
            Expr::col((Alias::new("vl"), Alias::new("id")))
                .equals((Alias::new("v"), Alias::new("visit_location_id"))),
        );
    stmt
}

fn mssql_visit_select_from() -> &'static str {
    "SELECT v.id, v.referer, v.[date], v.user_agent, v.visit_location_id, v.potential_bot, v.visited_url, v.redirect_url, v.[type], vl.country_code, vl.country_name, vl.region_name, vl.city_name, vl.timezone, vl.lat, vl.lon, vl.is_empty FROM visits v LEFT JOIN visit_locations vl ON vl.id = v.visit_location_id"
}

fn apply_visit_common_filters(
    stmt: &mut SelectStatement,
    mssql_clauses: &mut Vec<String>,
    mssql_params: &mut Vec<MssqlParam>,
    params: &ListVisitsParams,
) {
    if params.exclude_bots {
        stmt.and_where(Expr::col((Alias::new("v"), Alias::new("potential_bot"))).eq(false));
        mssql_clauses.push("v.potential_bot = 0".to_string());
    }
    if let Some(start) = params.date_range.start_date {
        let n = to_naive_utc(start);
        stmt.and_where(Expr::col((Alias::new("v"), Alias::new("date"))).gte(n));
        mssql_params.push(MssqlParam::DateTime(n));
        mssql_clauses.push(format!("v.[date] >= @P{}", mssql_params.len()));
    }
    if let Some(end) = params.date_range.end_date {
        let n = to_naive_utc(end);
        stmt.and_where(Expr::col((Alias::new("v"), Alias::new("date"))).lte(n));
        mssql_params.push(MssqlParam::DateTime(n));
        mssql_clauses.push(format!("v.[date] <= @P{}", mssql_params.len()));
    }
}

fn apply_visit_pagination(
    stmt: &mut SelectStatement,
    mssql_sql: &mut String,
    mssql_params: &mut Vec<MssqlParam>,
    page: u64,
    items_per_page: i64,
) {
    if let Some((offset, limit)) = Pagination::offset_and_limit(page, items_per_page) {
        stmt.limit(limit).offset(offset);
        let off_i64 = i64::try_from(offset).unwrap_or(i64::MAX);
        let lim_i64 = i64::try_from(limit).unwrap_or(10);
        mssql_params.push(MssqlParam::I64(off_i64));
        let p_off = mssql_params.len();
        mssql_params.push(MssqlParam::I64(lim_i64));
        let p_lim = mssql_params.len();
        let _ = write!(mssql_sql, " OFFSET @P{p_off} ROWS FETCH NEXT @P{p_lim} ROWS ONLY");
    }
}

fn map_visit_location(row: &OwnedRow) -> DbResult<Option<VisitLocationDto>> {
    if row.get_opt_i64("visit_location_id")?.is_none() {
        return Ok(None);
    }
    Ok(Some(VisitLocationDto {
        city_name: row.get_opt_string("city_name")?.unwrap_or_default(),
        country_code: row.get_opt_string("country_code")?.unwrap_or_default(),
        country_name: row.get_opt_string("country_name")?.unwrap_or_default(),
        latitude: row.get_f64("lat")?,
        longitude: row.get_f64("lon")?,
        region_name: row.get_opt_string("region_name")?.unwrap_or_default(),
        timezone: row.get_opt_string("timezone")?.unwrap_or_default(),
        is_empty: row.get_bool("is_empty")?,
    }))
}

fn map_visit_dto(row: &OwnedRow) -> DbResult<VisitDto> {
    Ok(VisitDto {
        referer: row.get_opt_string("referer")?.unwrap_or_default(),
        date: row.get_dt("date")?,
        user_agent: row.get_opt_string("user_agent")?.unwrap_or_default(),
        visit_location: map_visit_location(row)?,
        potential_bot: row.get_bool("potential_bot")?,
        visited_url: row.get_opt_string("visited_url")?,
        redirect_url: row.get_opt_string("redirect_url")?,
    })
}

fn map_orphan_visit_dto(row: &OwnedRow) -> DbResult<OrphanVisitDto> {
    let type_raw = row.get_string("type")?;
    let visit_type = VisitType::from_str_opt(&type_raw).unwrap_or(VisitType::InvalidShortUrl);
    Ok(OrphanVisitDto {
        referer: row.get_opt_string("referer")?.unwrap_or_default(),
        date: row.get_dt("date")?,
        user_agent: row.get_opt_string("user_agent")?.unwrap_or_default(),
        visit_location: map_visit_location(row)?,
        potential_bot: row.get_bool("potential_bot")?,
        visited_url: row.get_opt_string("visited_url")?,
        redirect_url: row.get_opt_string("redirect_url")?,
        visit_type,
    })
}
