use std::fmt::Write;

use sea_query::{Alias, Expr, ExprTrait, Func, JoinType, LikeExpr, Order, Query, SelectStatement};
use shlink_core::{
    ApiKey, CoreError, ListTagsParams, OrderDirection, Pagination, TagInfo, TagOrderableField,
    VisitsSummary, normalize_tag,
};

use crate::dialect::{DbRowAccess, MssqlParam};
use crate::error::{DbError, DbResult};
use crate::pool::DatabasePool;
use crate::repo::common::{
    append_api_key_scope_mssql, apply_api_key_scope_sea, cast_as_bigint, escape_like_pattern,
};

#[derive(Clone)]
pub struct TagRepo {
    pool: DatabasePool,
}

impl TagRepo {
    #[must_use]
    pub const fn new(pool: DatabasePool) -> Self {
        Self { pool }
    }

    pub async fn list_tags(
        &self,
        params: &ListTagsParams,
        api_key: Option<&ApiKey>,
    ) -> DbResult<(Vec<String>, Pagination)> {
        let total = self.count_matching_tags(params.search_term.as_deref(), api_key).await?;
        let pagination = Pagination::new(params.page, params.items_per_page, total);

        let mut stmt = Query::select();
        stmt.column((Alias::new("t"), Alias::new("name")))
            .from_as(Alias::new("tags"), Alias::new("t"));

        let mut mssql_clauses = Vec::new();
        let mut mssql_params = Vec::new();

        apply_tag_filters(
            &mut stmt,
            &mut mssql_clauses,
            &mut mssql_params,
            params.search_term.as_deref(),
            api_key,
        );

        let dir = match params.order_by.direction {
            OrderDirection::Asc => Order::Asc,
            OrderDirection::Desc => Order::Desc,
        };
        let order_dir = match params.order_by.field {
            Some(TagOrderableField::Tag) => (dir, params.order_by.direction.as_str()),
            _ => (Order::Asc, "ASC"),
        };
        stmt.order_by((Alias::new("t"), Alias::new("name")), order_dir.0);

        let mut mssql_sql = if mssql_clauses.is_empty() {
            "SELECT t.[name] FROM tags t".to_string()
        } else {
            format!("SELECT t.[name] FROM tags t WHERE {}", mssql_clauses.join(" AND "))
        };
        let _ = write!(mssql_sql, " ORDER BY t.[name] {}", order_dir.1);

        if let Some((offset, limit)) =
            Pagination::offset_and_limit(params.page, params.items_per_page)
        {
            stmt.limit(limit).offset(offset);
            let off_i64 = i64::try_from(offset).unwrap_or(i64::MAX);
            let lim_i64 = i64::try_from(limit).unwrap_or(10);
            mssql_params.push(MssqlParam::I64(off_i64));
            let p_off = mssql_params.len();
            mssql_params.push(MssqlParam::I64(lim_i64));
            let p_lim = mssql_params.len();
            let _ = write!(mssql_sql, " OFFSET @P{p_off} ROWS FETCH NEXT @P{p_lim} ROWS ONLY");
        }

        let rows = self.pool.select_all(&stmt, &mssql_sql, &mssql_params).await?;
        let mut names = Vec::with_capacity(rows.len());
        for row in rows {
            names.push(row.get_string("name")?);
        }
        Ok((names, pagination))
    }

    #[allow(clippy::too_many_lines)]
    pub async fn list_tags_stats(
        &self,
        params: &ListTagsParams,
        api_key: Option<&ApiKey>,
    ) -> DbResult<(Vec<TagInfo>, Pagination)> {
        let driver = self.pool.driver();
        let total = self.count_matching_tags(params.search_term.as_deref(), api_key).await?;
        let pagination = Pagination::new(params.page, params.items_per_page, total);

        let is_restricted = api_key.is_some_and(|k| !k.can_manage_tags());
        let join_type = if is_restricted { JoinType::InnerJoin } else { JoinType::LeftJoin };

        let mut tags_sub = Query::select();
        tags_sub
            .expr_as(Expr::col((Alias::new("t"), Alias::new("id"))), Alias::new("tag_id"))
            .expr_as(Expr::col((Alias::new("t"), Alias::new("name"))), Alias::new("tag"))
            .expr_as(Expr::cust("COUNT(DISTINCT s.id)"), Alias::new("short_urls_count"))
            .from_as(Alias::new("tags"), Alias::new("t"))
            .join_as(
                join_type,
                Alias::new("short_urls_in_tags"),
                Alias::new("st"),
                Expr::col((Alias::new("st"), Alias::new("tag_id")))
                    .equals((Alias::new("t"), Alias::new("id"))),
            )
            .join_as(
                join_type,
                Alias::new("short_urls"),
                Alias::new("s"),
                Expr::col((Alias::new("s"), Alias::new("id")))
                    .equals((Alias::new("st"), Alias::new("short_url_id"))),
            )
            .group_by_columns([
                (Alias::new("t"), Alias::new("id")),
                (Alias::new("t"), Alias::new("name")),
            ]);

        if is_restricted {
            apply_api_key_scope_sea(&mut tags_sub, "s", api_key);
        }
        if let Some(term) = params.search_term.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let pattern = escape_like_pattern(term);
            tags_sub.and_where(
                Func::lower(Expr::col((Alias::new("t"), Alias::new("name"))))
                    .like(LikeExpr::new(pattern).escape('\\')),
            );
        }

        let build_visits_sub = |exclude_bots: bool, agg_alias: &str| {
            let mut sub = Query::select();
            let sum_expr = cast_as_bigint(driver, Expr::cust("COALESCE(SUM(sc.count), 0)"));
            sub.expr_as(Expr::col((Alias::new("st"), Alias::new("tag_id"))), Alias::new("tag_id"))
                .expr_as(sum_expr, Alias::new(agg_alias))
                .from_as(Alias::new("short_url_visits_counts"), Alias::new("sc"))
                .join_as(
                    JoinType::InnerJoin,
                    Alias::new("short_urls_in_tags"),
                    Alias::new("st"),
                    Expr::col((Alias::new("st"), Alias::new("short_url_id")))
                        .equals((Alias::new("sc"), Alias::new("short_url_id"))),
                )
                .join_as(
                    JoinType::InnerJoin,
                    Alias::new("short_urls"),
                    Alias::new("s"),
                    Expr::col((Alias::new("s"), Alias::new("id")))
                        .equals((Alias::new("sc"), Alias::new("short_url_id"))),
                )
                .group_by_col((Alias::new("st"), Alias::new("tag_id")));

            if exclude_bots {
                sub.and_where(Expr::col((Alias::new("sc"), Alias::new("potential_bot"))).eq(false));
            }
            if is_restricted {
                apply_api_key_scope_sea(&mut sub, "s", api_key);
            }
            sub
        };

        let all_visits_sub = build_visits_sub(false, "visits");
        let non_bot_visits_sub = build_visits_sub(true, "non_bot_visits");

        let mut main_stmt = Query::select();
        main_stmt
            .expr_as(Expr::col((Alias::new("t"), Alias::new("tag"))), Alias::new("tag"))
            .expr_as(
                cast_as_bigint(driver, Expr::cust("COALESCE(v.visits, 0)")),
                Alias::new("visits"),
            )
            .expr_as(
                cast_as_bigint(driver, Expr::cust("COALESCE(b.non_bot_visits, 0)")),
                Alias::new("non_bot_visits"),
            )
            .expr_as(
                cast_as_bigint(driver, Expr::cust("COALESCE(t.short_urls_count, 0)")),
                Alias::new("short_urls_count"),
            )
            .from_subquery(tags_sub, Alias::new("t"))
            .join_subquery(
                JoinType::LeftJoin,
                all_visits_sub,
                Alias::new("v"),
                Expr::col((Alias::new("t"), Alias::new("tag_id")))
                    .equals((Alias::new("v"), Alias::new("tag_id"))),
            )
            .join_subquery(
                JoinType::LeftJoin,
                non_bot_visits_sub,
                Alias::new("b"),
                Expr::col((Alias::new("t"), Alias::new("tag_id")))
                    .equals((Alias::new("b"), Alias::new("tag_id"))),
            );

        let order_field = params.order_by.field.unwrap_or(TagOrderableField::Tag);
        let sea_dir = match params.order_by.direction {
            OrderDirection::Asc => Order::Asc,
            OrderDirection::Desc => Order::Desc,
        };
        let col_name = match order_field {
            TagOrderableField::Tag => "tag",
            TagOrderableField::ShortUrlsCount => "short_urls_count",
            TagOrderableField::Visits => "visits",
            TagOrderableField::NonBotVisits => "non_bot_visits",
        };
        main_stmt.order_by(Alias::new(col_name), sea_dir);
        if order_field != TagOrderableField::Tag {
            main_stmt.order_by(Alias::new("tag"), Order::Asc);
        }

        if let Some((offset, limit)) =
            Pagination::offset_and_limit(params.page, params.items_per_page)
        {
            main_stmt.limit(limit).offset(offset);
        }

        // Build equivalent T-SQL for MSSQL
        let mut mssql_params = Vec::new();
        let mut t_clauses = Vec::new();
        let mut v_clauses = Vec::new();
        let mut b_clauses = vec!["sc.potential_bot = 0".to_string()];

        if is_restricted {
            append_api_key_scope_mssql(&mut t_clauses, &mut mssql_params, "s", api_key);
            append_api_key_scope_mssql(&mut v_clauses, &mut mssql_params, "s", api_key);
            append_api_key_scope_mssql(&mut b_clauses, &mut mssql_params, "s", api_key);
        }
        if let Some(term) = params.search_term.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            mssql_params.push(MssqlParam::String(escape_like_pattern(term)));
            t_clauses.push(format!(r"LOWER(t.[name]) LIKE @P{} ESCAPE '\'", mssql_params.len()));
        }

        let mssql_join = if is_restricted { "INNER JOIN" } else { "LEFT JOIN" };
        let t_where = if t_clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", t_clauses.join(" AND "))
        };
        let v_where = if v_clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", v_clauses.join(" AND "))
        };
        let b_where = format!(" WHERE {}", b_clauses.join(" AND "));

        let order_dir_str = params.order_by.direction.as_str();
        let order_sql = if order_field == TagOrderableField::Tag {
            format!("ORDER BY tag {order_dir_str}")
        } else {
            format!("ORDER BY {col_name} {order_dir_str}, tag ASC")
        };

        let mut mssql_sql = format!(
            "SELECT t.tag,
                    CAST(COALESCE(v.visits, 0) AS BIGINT) AS visits,
                    CAST(COALESCE(b.non_bot_visits, 0) AS BIGINT) AS non_bot_visits,
                    CAST(COALESCE(t.short_urls_count, 0) AS BIGINT) AS short_urls_count
             FROM (
                SELECT t.id AS tag_id, t.[name] AS tag, COUNT_BIG(DISTINCT s.id) AS short_urls_count
                FROM tags t
                {mssql_join} short_urls_in_tags st ON st.tag_id = t.id
                {mssql_join} short_urls s ON s.id = st.short_url_id
                {t_where}
                GROUP BY t.id, t.[name]
             ) t
             LEFT JOIN (
                SELECT st.tag_id AS tag_id, CAST(COALESCE(SUM(sc.[count]), 0) AS BIGINT) AS visits
                FROM short_url_visits_counts sc
                INNER JOIN short_urls_in_tags st ON st.short_url_id = sc.short_url_id
                INNER JOIN short_urls s ON s.id = sc.short_url_id
                {v_where}
                GROUP BY st.tag_id
             ) v ON t.tag_id = v.tag_id
             LEFT JOIN (
                SELECT st.tag_id AS tag_id, CAST(COALESCE(SUM(sc.[count]), 0) AS BIGINT) AS non_bot_visits
                FROM short_url_visits_counts sc
                INNER JOIN short_urls_in_tags st ON st.short_url_id = sc.short_url_id
                INNER JOIN short_urls s ON s.id = sc.short_url_id
                {b_where}
                GROUP BY st.tag_id
             ) b ON t.tag_id = b.tag_id
             {order_sql}"
        );

        if let Some((offset, limit)) =
            Pagination::offset_and_limit(params.page, params.items_per_page)
        {
            let off_i64 = i64::try_from(offset).unwrap_or(i64::MAX);
            let lim_i64 = i64::try_from(limit).unwrap_or(10);
            mssql_params.push(MssqlParam::I64(off_i64));
            let p_off = mssql_params.len();
            mssql_params.push(MssqlParam::I64(lim_i64));
            let p_lim = mssql_params.len();
            let _ = write!(mssql_sql, " OFFSET @P{p_off} ROWS FETCH NEXT @P{p_lim} ROWS ONLY");
        }

        let rows = self.pool.select_all(&main_stmt, &mssql_sql, &mssql_params).await?;

        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let tag = row.get_string("tag")?;
            let total_visits = u64::try_from(row.get_i64("visits")?.max(0)).unwrap_or(0);
            let non_bots = u64::try_from(row.get_i64("non_bot_visits")?.max(0)).unwrap_or(0);
            let short_urls_count =
                u64::try_from(row.get_i64("short_urls_count")?.max(0)).unwrap_or(0);
            items.push(TagInfo::new(
                tag,
                short_urls_count,
                VisitsSummary::from_total_and_non_bots(total_visits, non_bots),
            ));
        }
        Ok((items, pagination))
    }

    pub async fn rename(
        &self,
        old_name: &str,
        new_name: &str,
        api_key: Option<&ApiKey>,
    ) -> DbResult<()> {
        if api_key.is_some_and(|k| !k.can_manage_tags()) {
            return Err(DbError::Core(CoreError::forbidden_tag_renaming()));
        }

        let old_norm = normalize_tag(old_name);
        let new_norm = normalize_tag(new_name);

        let existing = self.find_id_by_name(&old_norm).await?;
        let Some(tag_id) = existing else {
            return Err(DbError::Core(CoreError::TagNotFound(old_name.to_string())));
        };

        if old_norm != new_norm && self.find_id_by_name(&new_norm).await?.is_some() {
            return Err(DbError::Core(CoreError::TagConflict {
                old_name: old_norm,
                new_name: new_norm,
            }));
        }

        if old_norm == new_norm {
            return Ok(());
        }

        let mut update_stmt = Query::update();
        update_stmt
            .table(Alias::new("tags"))
            .value(Alias::new("name"), new_norm.as_str())
            .and_where(Expr::col(Alias::new("id")).eq(tag_id));

        self.pool
            .update_query(
                &update_stmt,
                "UPDATE tags SET [name] = @P1 WHERE id = @P2",
                &[MssqlParam::String(new_norm), MssqlParam::I64(tag_id)],
            )
            .await?;
        Ok(())
    }

    pub async fn delete(&self, names: &[String], api_key: Option<&ApiKey>) -> DbResult<u64> {
        if api_key.is_some_and(|k| !k.can_manage_tags()) {
            return Err(DbError::Core(CoreError::forbidden_tag_deletion()));
        }

        let normalized: Vec<String> =
            names.iter().map(|n| normalize_tag(n)).filter(|n| !n.is_empty()).collect();
        if normalized.is_empty() {
            return Ok(0);
        }

        let mut del_stmt = Query::delete();
        del_stmt
            .from_table(Alias::new("tags"))
            .and_where(Expr::col(Alias::new("name")).is_in(normalized.iter().map(String::as_str)));

        let placeholders: Vec<String> = (1..=normalized.len()).map(|i| format!("@P{i}")).collect();
        let mssql_sql = format!("DELETE FROM tags WHERE [name] IN ({})", placeholders.join(", "));
        let mssql_params: Vec<MssqlParam> =
            normalized.into_iter().map(MssqlParam::String).collect();

        self.pool.delete_query(&del_stmt, &mssql_sql, &mssql_params).await
    }

    pub async fn exists(&self, name: &str, api_key: Option<&ApiKey>) -> DbResult<bool> {
        let norm = normalize_tag(name);
        let mut stmt = Query::select();
        stmt.column((Alias::new("t"), Alias::new("id")))
            .from_as(Alias::new("tags"), Alias::new("t"))
            .and_where(Expr::col((Alias::new("t"), Alias::new("name"))).eq(norm.as_str()))
            .limit(1);

        let mut mssql_params = vec![MssqlParam::String(norm)];
        let mut mssql_clauses = vec!["t.[name] = @P1".to_string()];

        if api_key.is_some_and(|k| !k.can_manage_tags()) {
            stmt.join_as(
                JoinType::InnerJoin,
                Alias::new("short_urls_in_tags"),
                Alias::new("sit"),
                Expr::col((Alias::new("sit"), Alias::new("tag_id")))
                    .equals((Alias::new("t"), Alias::new("id"))),
            )
            .join_as(
                JoinType::InnerJoin,
                Alias::new("short_urls"),
                Alias::new("s"),
                Expr::col((Alias::new("s"), Alias::new("id")))
                    .equals((Alias::new("sit"), Alias::new("short_url_id"))),
            );
            apply_api_key_scope_sea(&mut stmt, "s", api_key);

            append_api_key_scope_mssql(&mut mssql_clauses, &mut mssql_params, "s", api_key);
        }

        let mssql_sql = if api_key.is_some_and(|k| !k.can_manage_tags()) {
            format!(
                "SELECT TOP 1 t.id FROM tags t INNER JOIN short_urls_in_tags sit ON sit.tag_id = t.id INNER JOIN short_urls s ON s.id = sit.short_url_id WHERE {}",
                mssql_clauses.join(" AND ")
            )
        } else {
            format!("SELECT TOP 1 t.id FROM tags t WHERE {}", mssql_clauses.join(" AND "))
        };

        Ok(self.pool.select_optional(&stmt, &mssql_sql, &mssql_params).await?.is_some())
    }

    async fn find_id_by_name(&self, normalized_name: &str) -> DbResult<Option<i64>> {
        let mut stmt = Query::select();
        stmt.column(Alias::new("id"))
            .from(Alias::new("tags"))
            .and_where(Expr::col(Alias::new("name")).eq(normalized_name))
            .limit(1);

        let row = self
            .pool
            .select_optional(
                &stmt,
                "SELECT TOP 1 id FROM tags WHERE [name] = @P1",
                &[MssqlParam::String(normalized_name.to_string())],
            )
            .await?;
        row.map(|r| r.get_i64("id")).transpose()
    }

    async fn count_matching_tags(
        &self,
        search_term: Option<&str>,
        api_key: Option<&ApiKey>,
    ) -> DbResult<u64> {
        let mut stmt = Query::select();
        stmt.expr_as(cast_as_bigint(self.pool.driver(), Expr::cust("COUNT(*)")), Alias::new("cnt"))
            .from_as(Alias::new("tags"), Alias::new("t"));

        let mut mssql_clauses = Vec::new();
        let mut mssql_params = Vec::new();
        apply_tag_filters(&mut stmt, &mut mssql_clauses, &mut mssql_params, search_term, api_key);

        let mssql_sql = if mssql_clauses.is_empty() {
            "SELECT COUNT_BIG(*) AS cnt FROM tags t".to_string()
        } else {
            format!("SELECT COUNT_BIG(*) AS cnt FROM tags t WHERE {}", mssql_clauses.join(" AND "))
        };

        let row = self.pool.select_optional(&stmt, &mssql_sql, &mssql_params).await?;
        match row {
            Some(r) => Ok(u64::try_from(r.get_i64("cnt")?.max(0)).unwrap_or(0)),
            None => Ok(0),
        }
    }
}

fn apply_tag_filters(
    stmt: &mut SelectStatement,
    mssql_clauses: &mut Vec<String>,
    mssql_params: &mut Vec<MssqlParam>,
    search_term: Option<&str>,
    api_key: Option<&ApiKey>,
) {
    if let Some(term) = search_term.map(str::trim).filter(|s| !s.is_empty()) {
        let pattern = escape_like_pattern(term);
        stmt.and_where(
            Func::lower(Expr::col((Alias::new("t"), Alias::new("name"))))
                .like(LikeExpr::new(pattern.clone()).escape('\\')),
        );
        mssql_params.push(MssqlParam::String(pattern));
        mssql_clauses.push(format!(r"LOWER(t.[name]) LIKE @P{} ESCAPE '\'", mssql_params.len()));
    }

    if api_key.is_some_and(|k| !k.can_manage_tags()) {
        let mut exists_sub = Query::select();
        exists_sub
            .expr(Expr::cust("1"))
            .from_as(Alias::new("short_urls_in_tags"), Alias::new("sit"))
            .join_as(
                JoinType::InnerJoin,
                Alias::new("short_urls"),
                Alias::new("s"),
                Expr::col((Alias::new("s"), Alias::new("id")))
                    .equals((Alias::new("sit"), Alias::new("short_url_id"))),
            )
            .and_where(
                Expr::col((Alias::new("sit"), Alias::new("tag_id")))
                    .equals((Alias::new("t"), Alias::new("id"))),
            );
        apply_api_key_scope_sea(&mut exists_sub, "s", api_key);
        stmt.and_where(Expr::exists(exists_sub));

        let mut inner_clauses = Vec::new();
        append_api_key_scope_mssql(&mut inner_clauses, mssql_params, "s", api_key);
        let extra = if inner_clauses.is_empty() {
            String::new()
        } else {
            format!(" AND {}", inner_clauses.join(" AND "))
        };
        mssql_clauses.push(format!(
            "EXISTS (SELECT 1 FROM short_urls_in_tags sit INNER JOIN short_urls s ON s.id = sit.short_url_id WHERE sit.tag_id = t.id{extra})"
        ));
    }
}
