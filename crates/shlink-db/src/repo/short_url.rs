use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use chrono::Utc;
use sea_query::{
    Alias, Cond, Expr, ExprTrait, Func, JoinType, LikeExpr, Order, Query, SelectStatement,
    SimpleExpr,
};
use shlink_core::{
    ApiKey, CoreError, DEFAULT_AUTHORITY, DbDriver, DeleteShortUrlsConfig, ImportedShortUrl,
    ListShortUrlsParams, OrderDirection, Pagination, ShortUrlCreation, ShortUrlEdition,
    ShortUrlEntity, ShortUrlIdentifier, ShortUrlMode, ShortUrlOrderableField, TagsMode, TriState,
    VisitsSummary, crop_title, long_url_hash, normalize_tag, normalize_tags,
};

use crate::dialect::{DbRowAccess, MssqlParam, mssql_execute, to_naive_utc};
use crate::error::{DbError, DbResult};
use crate::pool::DatabasePool;
use crate::repo::common::{
    DbTx, OwnedRow, append_api_key_scope_mssql, apply_api_key_scope_sea, cast_as_bigint,
    escape_like_pattern, is_pg_invalid_encoding, is_unique_violation,
};
use crate::repo::domain::DomainRepo;

#[derive(Clone)]
pub struct ShortUrlRepo {
    pool: DatabasePool,
}

impl ShortUrlRepo {
    #[must_use]
    pub const fn new(pool: DatabasePool) -> Self {
        Self { pool }
    }

    #[allow(clippy::too_many_lines)]
    pub async fn create(
        &self,
        creation: &ShortUrlCreation,
        api_key: Option<&ApiKey>,
    ) -> DbResult<ShortUrlEntity> {
        if creation.find_if_exists
            && let Some(existing) = self.find_one_matching(creation, api_key).await?
        {
            return Ok(existing);
        }

        let domain_id = match creation.domain.as_deref() {
            Some(auth) => Some(DomainRepo::new(self.pool.clone()).get_or_create(auth).await?.id),
            None => None,
        };

        let now = to_naive_utc(Utc::now());
        let max_visits_i32 = creation
            .max_visits
            .map(i32::try_from)
            .transpose()
            .map_err(|_| CoreError::InvalidArgument("maxVisits out of range".into()))?;
        let valid_since = creation.valid_since.map(to_naive_utc);
        let valid_until = creation.valid_until.map(to_naive_utc);
        let normalized_tags = normalize_tags(&creation.tags);
        let has_custom_slug = creation.custom_slug.is_some();

        let outer_attempts = if has_custom_slug { 1 } else { 8 };
        for outer in 0..outer_attempts {
            let mut tx = self.pool.begin_tx().await?;

            let mut resolved_code = String::new();
            let max_attempts = if has_custom_slug { 1 } else { 32 };
            for attempt in 0..max_attempts {
                let candidate = creation.generate_short_code();
                shlink_core::short_url::validate_code(&candidate)?;
                let in_use =
                    short_code_in_use_with_lock(&mut tx, &candidate, domain_id, creation.mode)
                        .await?;
                if !in_use {
                    resolved_code = candidate;
                    break;
                }
                if has_custom_slug {
                    let _ = tx.rollback().await;
                    return Err(DbError::Core(CoreError::NonUniqueSlug {
                        slug: candidate,
                        domain: creation.domain.clone(),
                    }));
                }
                if attempt + 1 == max_attempts {
                    let _ = tx.rollback().await;
                    return Err(DbError::Core(CoreError::Internal(
                        "failed to generate a unique short code after retries".to_string(),
                    )));
                }
            }

            let mut insert_stmt = Query::insert();
            insert_stmt
                .into_table(Alias::new("short_urls"))
                .columns([
                    Alias::new("original_url"),
                    Alias::new("long_url_hash"),
                    Alias::new("short_code"),
                    Alias::new("date_created"),
                    Alias::new("valid_since"),
                    Alias::new("valid_until"),
                    Alias::new("max_visits"),
                    Alias::new("import_source"),
                    Alias::new("import_original_short_code"),
                    Alias::new("domain_id"),
                    Alias::new("author_api_key_id"),
                    Alias::new("title"),
                    Alias::new("title_was_auto_resolved"),
                    Alias::new("crawlable"),
                    Alias::new("forward_query"),
                ])
                .values_panic([
                    creation.long_url.clone().into(),
                    creation.long_url_hash.to_vec().into(),
                    resolved_code.clone().into(),
                    now.into(),
                    valid_since.into(),
                    valid_until.into(),
                    max_visits_i32.into(),
                    Option::<String>::None.into(),
                    Option::<String>::None.into(),
                    domain_id.into(),
                    creation.author_api_key_id.into(),
                    creation.title.clone().into(),
                    creation.title_was_auto_resolved.into(),
                    creation.crawlable.into(),
                    creation.forward_query.into(),
                ]);

            let mssql_insert = "INSERT INTO short_urls (original_url, long_url_hash, short_code, date_created, valid_since, valid_until, max_visits, import_source, import_original_short_code, domain_id, author_api_key_id, title, title_was_auto_resolved, crawlable, forward_query) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3, @P4, @P5, @P6, @P7, NULL, NULL, @P8, @P9, @P10, @P11, @P12, @P13)";
            let mssql_params = [
                MssqlParam::String(creation.long_url.clone()),
                MssqlParam::Bytes(creation.long_url_hash.to_vec()),
                MssqlParam::String(resolved_code.clone()),
                MssqlParam::DateTime(now),
                MssqlParam::OptDateTime(valid_since),
                MssqlParam::OptDateTime(valid_until),
                MssqlParam::OptI32(max_visits_i32),
                MssqlParam::OptI64(domain_id),
                MssqlParam::OptI64(creation.author_api_key_id),
                MssqlParam::OptString(creation.title.clone()),
                MssqlParam::Bool(creation.title_was_auto_resolved),
                MssqlParam::Bool(creation.crawlable),
                MssqlParam::Bool(creation.forward_query),
            ];

            let id = match tx.insert_returning_id(&insert_stmt, mssql_insert, &mssql_params).await {
                Ok(id) => id,
                Err(e) if is_unique_violation(&e) => {
                    let _ = tx.rollback().await;
                    if has_custom_slug {
                        return Err(DbError::Core(CoreError::NonUniqueSlug {
                            slug: resolved_code,
                            domain: creation.domain.clone(),
                        }));
                    }
                    if outer + 1 == outer_attempts {
                        return Err(e);
                    }
                    continue;
                }
                Err(e) => {
                    let _ = tx.rollback().await;
                    return Err(e);
                }
            };

            attach_tags_tx(&mut tx, id, &normalized_tags).await?;
            tx.commit().await?;

            return Ok(ShortUrlEntity {
                id,
                original_url: creation.long_url.clone(),
                long_url_hash: creation.long_url_hash,
                short_code: resolved_code,
                date_created: now.and_utc(),
                valid_since: valid_since.map(|d| d.and_utc()),
                valid_until: valid_until.map(|d| d.and_utc()),
                max_visits: creation.max_visits,
                import_source: None,
                import_original_short_code: None,
                domain_id,
                domain: creation.domain.clone(),
                author_api_key_id: creation.author_api_key_id,
                title: creation.title.clone(),
                title_was_auto_resolved: creation.title_was_auto_resolved,
                crawlable: creation.crawlable,
                forward_query: creation.forward_query,
                tags: normalized_tags,
                visits_summary: VisitsSummary::empty(),
                has_redirect_rules: false,
            });
        }

        Err(DbError::Core(CoreError::Internal(
            "failed to create short URL after retries".to_string(),
        )))
    }

    #[allow(clippy::too_many_lines)]
    pub async fn create_imported(
        &self,
        imported: &ImportedShortUrl,
        mode: ShortUrlMode,
    ) -> DbResult<ShortUrlEntity> {
        self.create_imported_with_code(imported, mode, true).await
    }

    #[allow(clippy::too_many_lines)]
    pub async fn create_imported_with_code(
        &self,
        imported: &ImportedShortUrl,
        mode: ShortUrlMode,
        keep_code: bool,
    ) -> DbResult<ShortUrlEntity> {
        let domain_id = match imported.domain.as_deref() {
            Some(auth) if !auth.trim().is_empty() => {
                Some(DomainRepo::new(self.pool.clone()).get_or_create(auth).await?.id)
            }
            _ => None,
        };
        let domain_name =
            imported.domain.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);

        let hash = long_url_hash(&imported.long_url);
        let date_created = to_naive_utc(imported.created_at);
        let valid_since = imported.meta.valid_since.map(to_naive_utc);
        let valid_until = imported.meta.valid_until.map(to_naive_utc);
        let max_visits_i32 = imported
            .meta
            .max_visits
            .map(i32::try_from)
            .transpose()
            .map_err(|_| CoreError::InvalidArgument("maxVisits out of range".into()))?;
        let title = imported.title.as_deref().and_then(crop_title);
        let normalized_tags = normalize_tags(&imported.tags);
        let source_str = imported.source.as_str().to_string();

        let outer_attempts = 8;
        for outer in 0..outer_attempts {
            let mut tx = self.pool.begin_tx().await?;
            tx.lock_link(None).await?;
            let mut duplicate = Query::select();
            duplicate
                .column(Alias::new("id"))
                .from(Alias::new("short_urls"))
                .and_where(Expr::col(Alias::new("import_source")).eq(source_str.clone()))
                .and_where(
                    Expr::col(Alias::new("import_original_short_code"))
                        .eq(imported.short_code.clone()),
                );
            if let Some(id) = domain_id {
                duplicate.and_where(Expr::col(Alias::new("domain_id")).eq(id));
            } else {
                duplicate.and_where(Expr::col(Alias::new("domain_id")).is_null());
            }
            let existing=tx.select_optional(
                &duplicate,
                "SELECT id FROM short_urls WHERE import_source=@P1 AND import_original_short_code=@P2 AND (domain_id=@P3 OR (domain_id IS NULL AND @P3 IS NULL))",
                &[MssqlParam::String(source_str.clone()),MssqlParam::String(imported.short_code.clone()),MssqlParam::OptI64(domain_id)],
            ).await?;
            if !imported.short_code.is_empty() && existing.is_some() {
                tx.rollback().await?;
                return self
                    .find_by_imported_url(&source_str, &imported.short_code, domain_name.as_deref())
                    .await?
                    .ok_or_else(|| CoreError::RouteNotFound.into());
            }
            let mut short_code = if outer == 0 && keep_code && !imported.short_code.is_empty() {
                if mode == ShortUrlMode::Loose {
                    imported.short_code.to_lowercase()
                } else {
                    imported.short_code.clone()
                }
            } else {
                shlink_core::generate_random_short_code(5, mode)
            };
            shlink_core::short_url::validate_code(&short_code)?;
            if short_code.is_empty()
                || short_code_in_use_with_lock(&mut tx, &short_code, domain_id, mode).await?
            {
                for _ in 0..32 {
                    let candidate = shlink_core::generate_random_short_code(5, mode);
                    if !short_code_in_use_with_lock(&mut tx, &candidate, domain_id, mode).await? {
                        short_code = candidate;
                        break;
                    }
                }
            }

            let mut insert_stmt = Query::insert();
            insert_stmt
                .into_table(Alias::new("short_urls"))
                .columns([
                    Alias::new("original_url"),
                    Alias::new("long_url_hash"),
                    Alias::new("short_code"),
                    Alias::new("date_created"),
                    Alias::new("valid_since"),
                    Alias::new("valid_until"),
                    Alias::new("max_visits"),
                    Alias::new("import_source"),
                    Alias::new("import_original_short_code"),
                    Alias::new("domain_id"),
                    Alias::new("author_api_key_id"),
                    Alias::new("title"),
                    Alias::new("title_was_auto_resolved"),
                    Alias::new("crawlable"),
                    Alias::new("forward_query"),
                ])
                .values_panic([
                    imported.long_url.clone().into(),
                    hash.to_vec().into(),
                    short_code.clone().into(),
                    date_created.into(),
                    valid_since.into(),
                    valid_until.into(),
                    max_visits_i32.into(),
                    Some(source_str.clone()).into(),
                    Some(imported.short_code.clone()).into(),
                    domain_id.into(),
                    Option::<i64>::None.into(),
                    title.clone().into(),
                    false.into(),
                    imported.crawlable.into(),
                    imported.forward_query.into(),
                ]);

            let mssql_insert = "INSERT INTO short_urls (original_url, long_url_hash, short_code, date_created, valid_since, valid_until, max_visits, import_source, import_original_short_code, domain_id, author_api_key_id, title, title_was_auto_resolved, crawlable, forward_query) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9, @P10, NULL, @P11, @P12, @P13, @P14)";
            let mssql_params = [
                MssqlParam::String(imported.long_url.clone()),
                MssqlParam::Bytes(hash.to_vec()),
                MssqlParam::String(short_code.clone()),
                MssqlParam::DateTime(date_created),
                MssqlParam::OptDateTime(valid_since),
                MssqlParam::OptDateTime(valid_until),
                MssqlParam::OptI32(max_visits_i32),
                MssqlParam::OptString(Some(source_str.clone())),
                MssqlParam::OptString(Some(imported.short_code.clone())),
                MssqlParam::OptI64(domain_id),
                MssqlParam::OptString(title.clone()),
                MssqlParam::Bool(false),
                MssqlParam::Bool(imported.crawlable),
                MssqlParam::Bool(imported.forward_query),
            ];

            let id = match tx.insert_returning_id(&insert_stmt, mssql_insert, &mssql_params).await {
                Ok(id) => id,
                Err(e) if is_unique_violation(&e) => {
                    let _ = tx.rollback().await;
                    if outer + 1 == outer_attempts {
                        return Err(e);
                    }
                    continue;
                }
                Err(e) => {
                    let _ = tx.rollback().await;
                    return Err(e);
                }
            };

            attach_tags_tx(&mut tx, id, &normalized_tags).await?;
            let rules: Vec<_> = imported
                .redirect_rules
                .iter()
                .map(|r| shlink_core::SetShortUrlRedirectRule {
                    long_url: r.long_url.clone(),
                    conditions: r
                        .conditions
                        .iter()
                        .map(|c| shlink_core::RedirectCondition {
                            condition_type: c.condition_type,
                            match_key: c.match_key.clone(),
                            match_value: c.match_value.clone(),
                        })
                        .collect(),
                })
                .collect();
            super::redirect_rule::RedirectRuleRepo::insert_rules(&mut tx, id, &rules).await?;
            tx.commit().await?;

            return Ok(ShortUrlEntity {
                id,
                original_url: imported.long_url.clone(),
                long_url_hash: hash,
                short_code,
                date_created: date_created.and_utc(),
                valid_since: valid_since.map(|d| d.and_utc()),
                valid_until: valid_until.map(|d| d.and_utc()),
                max_visits: imported.meta.max_visits,
                import_source: Some(source_str),
                import_original_short_code: Some(imported.short_code.clone()),
                domain_id,
                domain: domain_name,
                author_api_key_id: None,
                title,
                title_was_auto_resolved: false,
                crawlable: imported.crawlable,
                forward_query: imported.forward_query,
                tags: normalized_tags,
                visits_summary: VisitsSummary::empty(),
                has_redirect_rules: !rules.is_empty(),
            });
        }

        Err(DbError::Core(CoreError::Internal(
            "failed to create imported short URL after retries".to_string(),
        )))
    }

    pub async fn find_one(
        &self,
        identifier: &ShortUrlIdentifier,
        api_key: Option<&ApiKey>,
    ) -> DbResult<Option<ShortUrlEntity>> {
        let mut stmt = base_short_url_select(self.pool.driver());
        stmt.and_where(
            Expr::col((Alias::new("s"), Alias::new("short_code")))
                .eq(identifier.short_code.as_str()),
        )
        .limit(1);

        let mut mssql_params = vec![MssqlParam::String(identifier.short_code.clone())];
        let mut mssql_clauses = vec!["s.short_code = @P1".to_string()];

        if let Some(dom) = identifier.domain.as_deref() {
            stmt.and_where(Expr::col((Alias::new("d"), Alias::new("authority"))).eq(dom));
            mssql_params.push(MssqlParam::String(dom.to_string()));
            mssql_clauses.push(format!("d.authority = @P{}", mssql_params.len()));
        } else {
            stmt.and_where(Expr::col((Alias::new("s"), Alias::new("domain_id"))).is_null());
            mssql_clauses.push("s.domain_id IS NULL".to_string());
        }

        apply_api_key_scope_sea(&mut stmt, "s", api_key);
        append_api_key_scope_mssql(&mut mssql_clauses, &mut mssql_params, "s", api_key);

        let mssql_sql =
            format!("{} WHERE {}", mssql_short_url_select(true), mssql_clauses.join(" AND "));

        let row = match self.pool.select_optional(&stmt, &mssql_sql, &mssql_params).await {
            Ok(r) => r,
            Err(e) if is_pg_invalid_encoding(&e) => return Ok(None),
            Err(e) => return Err(e),
        };

        let Some(row) = row else {
            return Ok(None);
        };
        let mut entities = self.hydrate_entities(vec![row]).await?;
        Ok(entities.pop())
    }

    pub async fn find_one_with_domain_fallback(
        &self,
        identifier: &ShortUrlIdentifier,
        mode: ShortUrlMode,
    ) -> DbResult<Option<ShortUrlEntity>> {
        let mut stmt = base_short_url_select(self.pool.driver());
        let mut mssql_params = Vec::new();
        let mut mssql_clauses = Vec::new();

        match mode {
            ShortUrlMode::Strict => {
                stmt.and_where(
                    Expr::col((Alias::new("s"), Alias::new("short_code")))
                        .eq(identifier.short_code.as_str()),
                );
                mssql_params.push(MssqlParam::String(identifier.short_code.clone()));
                mssql_clauses.push(format!("s.short_code = @P{}", mssql_params.len()));
            }
            ShortUrlMode::Loose => {
                let lower = identifier.short_code.to_lowercase();
                stmt.and_where(
                    Func::lower(Expr::col((Alias::new("s"), Alias::new("short_code"))))
                        .eq(lower.as_str()),
                );
                mssql_params.push(MssqlParam::String(lower));
                mssql_clauses
                    .push(format!("LOWER(s.short_code) = LOWER(@P{})", mssql_params.len()));
            }
        }

        let order_sql = if let Some(dom) = identifier.domain.as_deref() {
            stmt.cond_where(
                Cond::any()
                    .add(Expr::col((Alias::new("s"), Alias::new("domain_id"))).is_null())
                    .add(Expr::col((Alias::new("d"), Alias::new("authority"))).eq(dom)),
            );
            stmt.order_by_expr(
                Expr::cust("CASE WHEN s.domain_id IS NULL THEN 1 ELSE 0 END"),
                Order::Asc,
            );
            mssql_params.push(MssqlParam::String(dom.to_string()));
            mssql_clauses
                .push(format!("(s.domain_id IS NULL OR d.authority = @P{})", mssql_params.len()));
            " ORDER BY CASE WHEN s.domain_id IS NULL THEN 1 ELSE 0 END ASC, s.id ASC"
        } else {
            stmt.and_where(Expr::col((Alias::new("s"), Alias::new("domain_id"))).is_null());
            mssql_clauses.push("s.domain_id IS NULL".to_string());
            " ORDER BY s.id ASC"
        };
        stmt.order_by((Alias::new("s"), Alias::new("id")), Order::Asc).limit(1);

        let mssql_sql = format!(
            "{} WHERE {}{}",
            mssql_short_url_select(true),
            mssql_clauses.join(" AND "),
            order_sql
        );

        let row = match self.pool.select_optional(&stmt, &mssql_sql, &mssql_params).await {
            Ok(r) => r,
            Err(e) if is_pg_invalid_encoding(&e) => return Ok(None),
            Err(e) => return Err(e),
        };

        let Some(row) = row else {
            return Ok(None);
        };
        let mut entities = self.hydrate_entities(vec![row]).await?;
        Ok(entities.pop())
    }

    pub async fn check_loose_codes(&self) -> DbResult<()> {
        let mut stmt = Query::select();
        stmt.column(Alias::new("domain_id"))
            .from(Alias::new("short_urls"))
            .group_by_col(Alias::new("domain_id"))
            .add_group_by([Func::lower(Expr::col(Alias::new("short_code"))).into()])
            .and_having(Expr::cust("COUNT(*) > 1"))
            .limit(1);
        if self.pool.select_optional(&stmt,"SELECT TOP 1 domain_id FROM short_urls GROUP BY domain_id, LOWER(short_code) HAVING COUNT(*) > 1",&[]).await?.is_some(){return Err(CoreError::InvalidConfig("Resolve case-colliding short codes before enabling loose mode".into()).into())}
        Ok(())
    }

    pub async fn find_one_matching(
        &self,
        creation: &ShortUrlCreation,
        api_key: Option<&ApiKey>,
    ) -> DbResult<Option<ShortUrlEntity>> {
        let mut stmt = base_short_url_select(self.pool.driver());
        let hash_vec = creation.long_url_hash.to_vec();
        stmt.and_where(
            Expr::col((Alias::new("s"), Alias::new("long_url_hash"))).eq(hash_vec.clone()),
        );

        let mut mssql_params = vec![MssqlParam::Bytes(hash_vec)];
        let mut mssql_clauses = vec!["s.long_url_hash = @P1".to_string()];

        if let Some(ref slug) = creation.custom_slug {
            let full_slug = format!("{}{}", creation.path_prefix.as_deref().unwrap_or(""), slug);
            stmt.and_where(
                Expr::col((Alias::new("s"), Alias::new("short_code"))).eq(full_slug.as_str()),
            );
            mssql_params.push(MssqlParam::String(full_slug));
            mssql_clauses.push(format!("s.short_code = @P{}", mssql_params.len()));
        }

        if let Some(max_visits) = creation.max_visits {
            let mv_i32 = i32::try_from(max_visits).unwrap_or(i32::MAX);
            stmt.and_where(Expr::col((Alias::new("s"), Alias::new("max_visits"))).eq(mv_i32));
            mssql_params.push(MssqlParam::I32(mv_i32));
            mssql_clauses.push(format!("s.max_visits = @P{}", mssql_params.len()));
        }

        if let Some(vs) = creation.valid_since {
            let vs_n = to_naive_utc(vs);
            stmt.and_where(Expr::col((Alias::new("s"), Alias::new("valid_since"))).eq(vs_n));
            mssql_params.push(MssqlParam::DateTime(vs_n));
            mssql_clauses.push(format!("s.valid_since = @P{}", mssql_params.len()));
        }

        if let Some(vu) = creation.valid_until {
            let vu_n = to_naive_utc(vu);
            stmt.and_where(Expr::col((Alias::new("s"), Alias::new("valid_until"))).eq(vu_n));
            mssql_params.push(MssqlParam::DateTime(vu_n));
            mssql_clauses.push(format!("s.valid_until = @P{}", mssql_params.len()));
        }

        if let Some(ref dom) = creation.domain {
            stmt.and_where(Expr::col((Alias::new("d"), Alias::new("authority"))).eq(dom.as_str()));
            mssql_params.push(MssqlParam::String(dom.clone()));
            mssql_clauses.push(format!("d.authority = @P{}", mssql_params.len()));
        }
        apply_api_key_scope_sea(&mut stmt, "s", api_key);
        append_api_key_scope_mssql(&mut mssql_clauses, &mut mssql_params, "s", api_key);

        let tags = normalize_tags(&creation.tags);
        for tag in &tags {
            stmt.and_where(exists_short_url_tag_eq(tag));
            mssql_params.push(MssqlParam::String(tag.clone()));
            mssql_clauses.push(format!(
                "EXISTS (SELECT 1 FROM short_urls_in_tags sit INNER JOIN tags t ON t.id = sit.tag_id WHERE sit.short_url_id = s.id AND t.[name] = @P{})",
                mssql_params.len()
            ));
        }
        if !tags.is_empty() {
            let tags_len = i64::try_from(tags.len()).unwrap_or(0);
            let mut count_sub = Query::select();
            count_sub
                .expr(Expr::cust("COUNT(*)"))
                .from_as(Alias::new("short_urls_in_tags"), Alias::new("sit"))
                .and_where(
                    Expr::col((Alias::new("sit"), Alias::new("short_url_id")))
                        .equals((Alias::new("s"), Alias::new("id"))),
                );
            let sub_expr =
                SimpleExpr::SubQuery(None, Box::new(count_sub.into_sub_query_statement()));
            stmt.and_where(Expr::val(tags_len).eq(sub_expr));
            mssql_params.push(MssqlParam::I64(tags_len));
            mssql_clauses.push(format!(
            "(SELECT COUNT_BIG(*) FROM short_urls_in_tags sit WHERE sit.short_url_id = s.id) = @P{}",
            mssql_params.len()
        ));
        }
        stmt.order_by((Alias::new("s"), Alias::new("id")), Order::Asc).limit(1);

        let mssql_sql = format!(
            "{} WHERE {} ORDER BY s.id ASC",
            mssql_short_url_select(true),
            mssql_clauses.join(" AND ")
        );

        let row = self.pool.select_optional(&stmt, &mssql_sql, &mssql_params).await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut entities = self.hydrate_entities(vec![row]).await?;
        Ok(entities.pop())
    }

    pub async fn find_by_imported_url(
        &self,
        source: &str,
        original_short_code: &str,
        domain: Option<&str>,
    ) -> DbResult<Option<ShortUrlEntity>> {
        let mut stmt = base_short_url_select(self.pool.driver());
        stmt.and_where(
            Expr::col((Alias::new("s"), Alias::new("import_original_short_code")))
                .eq(original_short_code),
        )
        .and_where(Expr::col((Alias::new("s"), Alias::new("import_source"))).eq(source))
        .limit(1);

        let mut mssql_params = vec![
            MssqlParam::String(original_short_code.to_string()),
            MssqlParam::String(source.to_string()),
        ];
        let mut mssql_clauses = vec![
            "s.import_original_short_code = @P1".to_string(),
            "s.import_source = @P2".to_string(),
        ];

        if let Some(dom) = domain {
            stmt.and_where(Expr::col((Alias::new("d"), Alias::new("authority"))).eq(dom));
            mssql_params.push(MssqlParam::String(dom.to_string()));
            mssql_clauses.push(format!("d.authority = @P{}", mssql_params.len()));
        } else {
            stmt.and_where(Expr::col((Alias::new("s"), Alias::new("domain_id"))).is_null());
            mssql_clauses.push("s.domain_id IS NULL".to_string());
        }

        let mssql_sql =
            format!("{} WHERE {}", mssql_short_url_select(true), mssql_clauses.join(" AND "));

        let row = self.pool.select_optional(&stmt, &mssql_sql, &mssql_params).await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut entities = self.hydrate_entities(vec![row]).await?;
        Ok(entities.pop())
    }

    #[allow(clippy::too_many_lines)]
    pub async fn update(
        &self,
        identifier: &ShortUrlIdentifier,
        edition: &ShortUrlEdition,
        api_key: Option<&ApiKey>,
    ) -> DbResult<ShortUrlEntity> {
        let mut entity = self.find_one(identifier, api_key).await?.ok_or_else(|| {
            DbError::Core(CoreError::ShortUrlNotFound {
                short_code: identifier.short_code.clone(),
                domain: identifier.domain.clone(),
            })
        })?;

        let mut tx = self.pool.begin_tx().await?;
        tx.lock_link(Some(entity.id)).await?;
        let mut current = base_short_url_select(tx.driver());
        current.and_where(Expr::col((Alias::new("s"), Alias::new("id"))).eq(entity.id));
        let row = tx
            .select_optional(
                &current,
                &format!("{} WHERE s.id=@P1", mssql_short_url_select(true)),
                &[MssqlParam::I64(entity.id)],
            )
            .await?
            .ok_or(CoreError::RouteNotFound)?;
        let mut fresh = map_short_url_row(&row)?;
        fresh.tags = entity.tags;
        fresh.has_redirect_rules = entity.has_redirect_rules;
        entity = fresh;
        if let Some(ref new_long_url) = edition.long_url {
            entity.original_url = new_long_url.clone();
            entity.long_url_hash = long_url_hash(new_long_url);
        }

        match edition.valid_since {
            TriState::Missing => {}
            TriState::Null => entity.valid_since = None,
            TriState::Value(dt) => entity.valid_since = Some(to_naive_utc(dt).and_utc()),
        }
        match edition.valid_until {
            TriState::Missing => {}
            TriState::Null => entity.valid_until = None,
            TriState::Value(dt) => entity.valid_until = Some(to_naive_utc(dt).and_utc()),
        }
        match edition.max_visits {
            TriState::Missing => {}
            TriState::Null => entity.max_visits = None,
            TriState::Value(m) => entity.max_visits = Some(m),
        }
        if let Some(crawlable) = edition.crawlable {
            entity.crawlable = crawlable;
        }
        if let Some(forward_query) = edition.forward_query {
            entity.forward_query = forward_query;
        }
        match &edition.title {
            TriState::Missing => {}
            TriState::Null => {
                entity.title = None;
                entity.title_was_auto_resolved = false;
            }
            TriState::Value(raw) => {
                if entity.title.is_none()
                    || !edition.title_was_auto_resolved
                    || entity.title_was_auto_resolved
                {
                    entity.title = crop_title(raw);
                    entity.title_was_auto_resolved = edition.title_was_auto_resolved;
                }
            }
        }

        let max_visits_i32 = entity
            .max_visits
            .map(i32::try_from)
            .transpose()
            .map_err(|_| CoreError::InvalidArgument("maxVisits out of range".into()))?;
        let valid_since_n = entity.valid_since.map(to_naive_utc);
        let valid_until_n = entity.valid_until.map(to_naive_utc);

        let mut update_stmt = Query::update();
        update_stmt
            .table(Alias::new("short_urls"))
            .value(Alias::new("original_url"), entity.original_url.as_str())
            .value(Alias::new("long_url_hash"), entity.long_url_hash.to_vec())
            .value(Alias::new("valid_since"), valid_since_n)
            .value(Alias::new("valid_until"), valid_until_n)
            .value(Alias::new("max_visits"), max_visits_i32)
            .value(Alias::new("title"), entity.title.clone())
            .value(Alias::new("title_was_auto_resolved"), entity.title_was_auto_resolved)
            .value(Alias::new("crawlable"), entity.crawlable)
            .value(Alias::new("forward_query"), entity.forward_query)
            .and_where(Expr::col(Alias::new("id")).eq(entity.id));

        let mssql_update = "UPDATE short_urls SET original_url = @P1, long_url_hash = @P2, valid_since = @P3, valid_until = @P4, max_visits = @P5, title = @P6, title_was_auto_resolved = @P7, crawlable = @P8, forward_query = @P9 WHERE id = @P10";
        tx.update(
            &update_stmt,
            mssql_update,
            &[
                MssqlParam::String(entity.original_url.clone()),
                MssqlParam::Bytes(entity.long_url_hash.to_vec()),
                MssqlParam::OptDateTime(valid_since_n),
                MssqlParam::OptDateTime(valid_until_n),
                MssqlParam::OptI32(max_visits_i32),
                MssqlParam::OptString(entity.title.clone()),
                MssqlParam::Bool(entity.title_was_auto_resolved),
                MssqlParam::Bool(entity.crawlable),
                MssqlParam::Bool(entity.forward_query),
                MssqlParam::I64(entity.id),
            ],
        )
        .await?;

        if let Some(ref raw_tags) = edition.tags {
            let normalized = normalize_tags(raw_tags);
            let mut del_stmt = Query::delete();
            del_stmt
                .from_table(Alias::new("short_urls_in_tags"))
                .and_where(Expr::col(Alias::new("short_url_id")).eq(entity.id));
            tx.delete(
                &del_stmt,
                "DELETE FROM short_urls_in_tags WHERE short_url_id = @P1",
                &[MssqlParam::I64(entity.id)],
            )
            .await?;
            attach_tags_tx(&mut tx, entity.id, &normalized).await?;
            entity.tags = normalized;
        }

        tx.commit().await?;
        Ok(entity)
    }

    pub async fn delete(
        &self,
        identifier: &ShortUrlIdentifier,
        ignore_threshold: bool,
        threshold_cfg: DeleteShortUrlsConfig,
        api_key: Option<&ApiKey>,
    ) -> DbResult<()> {
        let entity = self.find_one(identifier, api_key).await?.ok_or_else(|| {
            DbError::Core(CoreError::ShortUrlNotFound {
                short_code: identifier.short_code.clone(),
                domain: identifier.domain.clone(),
            })
        })?;

        if !ignore_threshold
            && threshold_cfg.check_visits_threshold
            && entity.visits_summary.total >= threshold_cfg.visits_threshold
        {
            return Err(DbError::Core(CoreError::DeleteShortUrlThreshold {
                short_code: identifier.short_code.clone(),
                domain: identifier.domain.clone(),
                threshold: threshold_cfg.visits_threshold,
            }));
        }

        let mut del_stmt = Query::delete();
        del_stmt
            .from_table(Alias::new("short_urls"))
            .and_where(Expr::col(Alias::new("id")).eq(entity.id));

        let mut tx = self.pool.begin_tx().await?;
        tx.lock_link(Some(entity.id)).await?;
        tx.delete(
            &del_stmt,
            "DELETE FROM short_urls WHERE id = @P1",
            &[MssqlParam::I64(entity.id)],
        )
        .await?;
        tx.prune_locations().await?;
        tx.commit().await
    }

    pub async fn delete_expired(&self, evaluate_max_visits: bool, dry_run: bool) -> DbResult<u64> {
        let now = to_naive_utc(Utc::now());

        let mut cond_sea = Cond::any().add(
            Expr::col(Alias::new("valid_until"))
                .is_not_null()
                .and(Expr::col(Alias::new("valid_until")).lt(now)),
        );
        let mssql_params = vec![MssqlParam::DateTime(now)];
        let mut mssql_or = vec!["(valid_until IS NOT NULL AND valid_until < @P1)".to_string()];

        if evaluate_max_visits {
            cond_sea = cond_sea.add(
                Expr::col(Alias::new("max_visits"))
                    .is_not_null()
                    .and(Expr::cust(
                        "max_visits <= (SELECT COALESCE(SUM(vc.count), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = short_urls.id)",
                    )),
            );
            mssql_or.push(
                "(max_visits IS NOT NULL AND max_visits <= (SELECT COALESCE(SUM(vc.[count]), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = short_urls.id))".to_string(),
            );
        }

        if dry_run {
            let mut count_stmt = Query::select();
            count_stmt
                .expr_as(
                    cast_as_bigint(self.pool.driver(), Expr::cust("COUNT(*)")),
                    Alias::new("cnt"),
                )
                .from(Alias::new("short_urls"))
                .cond_where(cond_sea);

            let mssql_sql = format!(
                "SELECT COUNT_BIG(*) AS cnt FROM short_urls WHERE {}",
                mssql_or.join(" OR ")
            );
            let row = self.pool.select_optional(&count_stmt, &mssql_sql, &mssql_params).await?;
            return match row {
                Some(r) => Ok(u64::try_from(r.get_i64("cnt")?.max(0)).unwrap_or(0)),
                None => Ok(0),
            };
        }

        let mut del_stmt = Query::delete();
        del_stmt.from_table(Alias::new("short_urls")).cond_where(cond_sea);
        let mssql_sql = format!("DELETE FROM short_urls WHERE {}", mssql_or.join(" OR "));
        let mut tx = self.pool.begin_tx().await?;
        let count = tx.delete(&del_stmt, &mssql_sql, &mssql_params).await?;
        tx.prune_locations().await?;
        tx.commit().await?;
        Ok(count)
    }

    #[allow(clippy::too_many_lines)]
    pub async fn list(
        &self,
        params: &ListShortUrlsParams,
        api_key: Option<&ApiKey>,
    ) -> DbResult<(Vec<ShortUrlEntity>, Pagination)> {
        self.list_with_default_domain(params, api_key, "").await
    }

    #[allow(clippy::too_many_lines)]
    pub async fn list_with_default_domain(
        &self,
        params: &ListShortUrlsParams,
        api_key: Option<&ApiKey>,
        default_domain: &str,
    ) -> DbResult<(Vec<ShortUrlEntity>, Pagination)> {
        let driver = self.pool.driver();

        // 1. Count total items
        let mut count_stmt = Query::select();
        count_stmt
            .expr_as(cast_as_bigint(driver, Expr::cust("COUNT(*)")), Alias::new("cnt"))
            .from_as(Alias::new("short_urls"), Alias::new("s"))
            .join_as(
                JoinType::LeftJoin,
                Alias::new("domains"),
                Alias::new("d"),
                Expr::col((Alias::new("d"), Alias::new("id")))
                    .equals((Alias::new("s"), Alias::new("domain_id"))),
            );

        let mut mssql_clauses = Vec::new();
        let mut mssql_params = Vec::new();
        apply_list_filters(
            &mut count_stmt,
            &mut mssql_clauses,
            &mut mssql_params,
            params,
            api_key,
            default_domain,
        );

        let mssql_where = if mssql_clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", mssql_clauses.join(" AND "))
        };
        let mssql_count_sql = format!(
            "SELECT COUNT_BIG(*) AS cnt FROM short_urls s LEFT JOIN domains d ON d.id = s.domain_id{mssql_where}"
        );
        let count_row =
            self.pool.select_optional(&count_stmt, &mssql_count_sql, &mssql_params).await?;
        let total = match count_row {
            Some(r) => u64::try_from(r.get_i64("cnt")?.max(0)).unwrap_or(0),
            None => 0,
        };
        let pagination = Pagination::new(params.page, params.items_per_page, total);

        // 2. Fetch page rows
        let mut list_stmt = base_short_url_select(driver);
        let mut mssql_list_clauses = Vec::new();
        let mut mssql_list_params = Vec::new();
        apply_list_filters(
            &mut list_stmt,
            &mut mssql_list_clauses,
            &mut mssql_list_params,
            params,
            api_key,
            default_domain,
        );

        let dir_sea = match params.order_by.direction {
            OrderDirection::Asc => Order::Asc,
            OrderDirection::Desc => Order::Desc,
        };
        let dir_sql = params.order_by.direction.as_str();
        let mssql_order = match params.order_by.field {
            None => {
                list_stmt.order_by((Alias::new("s"), Alias::new("date_created")), Order::Desc);
                list_stmt.order_by((Alias::new("s"), Alias::new("id")), Order::Desc);
                "ORDER BY s.date_created DESC, s.id DESC".to_string()
            }
            Some(ShortUrlOrderableField::LongUrl) => {
                list_stmt.order_by((Alias::new("s"), Alias::new("original_url")), dir_sea);
                list_stmt.order_by((Alias::new("s"), Alias::new("id")), Order::Desc);
                format!("ORDER BY s.original_url {dir_sql}, s.id DESC")
            }
            Some(ShortUrlOrderableField::ShortCode) => {
                list_stmt.order_by((Alias::new("s"), Alias::new("short_code")), dir_sea);
                list_stmt.order_by((Alias::new("s"), Alias::new("id")), Order::Desc);
                format!("ORDER BY s.short_code {dir_sql}, s.id DESC")
            }
            Some(ShortUrlOrderableField::DateCreated) => {
                list_stmt.order_by((Alias::new("s"), Alias::new("date_created")), dir_sea);
                list_stmt.order_by((Alias::new("s"), Alias::new("id")), Order::Desc);
                format!("ORDER BY s.date_created {dir_sql}, s.id DESC")
            }
            Some(ShortUrlOrderableField::Title) => {
                list_stmt.order_by(Alias::new("sort_title"), dir_sea);
                list_stmt.order_by((Alias::new("s"), Alias::new("id")), Order::Desc);
                format!("ORDER BY sort_title {dir_sql}, s.id DESC")
            }
            Some(ShortUrlOrderableField::Visits) => {
                list_stmt.order_by(Alias::new("visits_total"), dir_sea);
                list_stmt.order_by((Alias::new("s"), Alias::new("id")), Order::Desc);
                format!("ORDER BY visits_total {dir_sql}, s.id DESC")
            }
            Some(ShortUrlOrderableField::NonBotVisits) => {
                list_stmt.order_by(Alias::new("non_bot_visits"), dir_sea);
                list_stmt.order_by((Alias::new("s"), Alias::new("id")), Order::Desc);
                format!("ORDER BY non_bot_visits {dir_sql}, s.id DESC")
            }
        };

        let mssql_list_where = if mssql_list_clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", mssql_list_clauses.join(" AND "))
        };
        let mut mssql_list_sql =
            format!("{}{mssql_list_where} {mssql_order}", mssql_short_url_select(false));

        if let Some((offset, limit)) =
            Pagination::offset_and_limit(params.page, params.items_per_page)
        {
            list_stmt.limit(limit).offset(offset);
            let off_i64 = i64::try_from(offset).unwrap_or(i64::MAX);
            let lim_i64 = i64::try_from(limit).unwrap_or(10);
            mssql_list_params.push(MssqlParam::I64(off_i64));
            let p_off = mssql_list_params.len();
            mssql_list_params.push(MssqlParam::I64(lim_i64));
            let p_lim = mssql_list_params.len();
            let _ = write!(mssql_list_sql, " OFFSET @P{p_off} ROWS FETCH NEXT @P{p_lim} ROWS ONLY");
        }

        let rows = self.pool.select_all(&list_stmt, &mssql_list_sql, &mssql_list_params).await?;
        let entities = self.hydrate_entities(rows).await?;
        Ok((entities, pagination))
    }

    pub async fn list_crawlable_short_codes(&self) -> DbResult<Vec<String>> {
        let mut stmt = Query::select();
        stmt.distinct()
            .column(Alias::new("short_code"))
            .from(Alias::new("short_urls"))
            .and_where(Expr::col(Alias::new("crawlable")).eq(true))
            .order_by(Alias::new("short_code"), Order::Asc);

        let rows = self
            .pool
            .select_all(
                &stmt,
                "SELECT DISTINCT short_code FROM short_urls WHERE crawlable = 1 ORDER BY short_code ASC",
                &[],
            )
            .await?;

        let mut codes = Vec::with_capacity(rows.len());
        for row in rows {
            codes.push(row.get_string("short_code")?);
        }
        Ok(codes)
    }

    async fn hydrate_entities(&self, rows: Vec<OwnedRow>) -> DbResult<Vec<ShortUrlEntity>> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        let mut entities = Vec::with_capacity(rows.len());
        let mut ids = Vec::with_capacity(rows.len());
        for row in &rows {
            let entity = map_short_url_row(row)?;
            ids.push(entity.id);
            entities.push(entity);
        }

        let mut tags_map = HashMap::new();
        let mut rules_set = HashSet::<i64>::new();
        for chunk in ids.chunks(900) {
            tags_map.extend(self.load_tags_for_short_urls(chunk).await?);
            rules_set.extend(self.load_has_redirect_rules(chunk).await?);
        }

        for entity in &mut entities {
            if let Some(tags) = tags_map.remove(&entity.id) {
                entity.tags = tags;
            }
            entity.has_redirect_rules = rules_set.contains(&entity.id);
        }

        Ok(entities)
    }

    async fn load_tags_for_short_urls(
        &self,
        short_url_ids: &[i64],
    ) -> DbResult<HashMap<i64, Vec<String>>> {
        if short_url_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let mut stmt = Query::select();
        stmt.column((Alias::new("sit"), Alias::new("short_url_id")))
            .column((Alias::new("t"), Alias::new("name")))
            .from_as(Alias::new("short_urls_in_tags"), Alias::new("sit"))
            .join_as(
                JoinType::InnerJoin,
                Alias::new("tags"),
                Alias::new("t"),
                Expr::col((Alias::new("t"), Alias::new("id")))
                    .equals((Alias::new("sit"), Alias::new("tag_id"))),
            )
            .and_where(
                Expr::col((Alias::new("sit"), Alias::new("short_url_id")))
                    .is_in(short_url_ids.iter().copied()),
            )
            .order_by((Alias::new("t"), Alias::new("name")), Order::Asc);

        let placeholders: Vec<String> =
            (1..=short_url_ids.len()).map(|i| format!("@P{i}")).collect();
        let mssql_sql = format!(
            "SELECT sit.short_url_id, t.[name] FROM short_urls_in_tags sit INNER JOIN tags t ON t.id = sit.tag_id WHERE sit.short_url_id IN ({}) ORDER BY t.[name] ASC",
            placeholders.join(", ")
        );
        let mssql_params: Vec<MssqlParam> =
            short_url_ids.iter().copied().map(MssqlParam::I64).collect();

        let rows = self.pool.select_all(&stmt, &mssql_sql, &mssql_params).await?;
        let mut map: HashMap<i64, Vec<String>> = HashMap::new();
        for row in rows {
            let su_id = row.get_i64("short_url_id")?;
            let name = row.get_string("name")?;
            map.entry(su_id).or_default().push(name);
        }
        Ok(map)
    }

    async fn load_has_redirect_rules(&self, short_url_ids: &[i64]) -> DbResult<HashSet<i64>> {
        if short_url_ids.is_empty() {
            return Ok(HashSet::new());
        }

        let mut stmt = Query::select();
        stmt.distinct()
            .column(Alias::new("short_url_id"))
            .from(Alias::new("short_url_redirect_rules"))
            .and_where(Expr::col(Alias::new("short_url_id")).is_in(short_url_ids.iter().copied()));

        let placeholders: Vec<String> =
            (1..=short_url_ids.len()).map(|i| format!("@P{i}")).collect();
        let mssql_sql = format!(
            "SELECT DISTINCT short_url_id FROM short_url_redirect_rules WHERE short_url_id IN ({})",
            placeholders.join(", ")
        );
        let mssql_params: Vec<MssqlParam> =
            short_url_ids.iter().copied().map(MssqlParam::I64).collect();

        let rows = self.pool.select_all(&stmt, &mssql_sql, &mssql_params).await?;
        let mut set = HashSet::with_capacity(rows.len());
        for row in rows {
            set.insert(row.get_i64("short_url_id")?);
        }
        Ok(set)
    }
}

fn base_short_url_select(driver: DbDriver) -> SelectStatement {
    let mut stmt = Query::select();
    stmt.column((Alias::new("s"), Alias::new("id")))
        .column((Alias::new("s"), Alias::new("original_url")))
        .column((Alias::new("s"), Alias::new("long_url_hash")))
        .column((Alias::new("s"), Alias::new("short_code")))
        .column((Alias::new("s"), Alias::new("date_created")))
        .column((Alias::new("s"), Alias::new("valid_since")))
        .column((Alias::new("s"), Alias::new("valid_until")))
        .column((Alias::new("s"), Alias::new("max_visits")))
        .column((Alias::new("s"), Alias::new("import_source")))
        .column((Alias::new("s"), Alias::new("import_original_short_code")))
        .column((Alias::new("s"), Alias::new("domain_id")))
        .expr_as(
            Expr::col((Alias::new("d"), Alias::new("authority"))),
            Alias::new("domain_authority"),
        )
        .column((Alias::new("s"), Alias::new("author_api_key_id")))
        .column((Alias::new("s"), Alias::new("title")))
        .column((Alias::new("s"), Alias::new("title_was_auto_resolved")))
        .column((Alias::new("s"), Alias::new("crawlable")))
        .column((Alias::new("s"), Alias::new("forward_query")))
        .expr_as(
            Expr::cust("COALESCE(s.title, '')"),
            Alias::new("sort_title"),
        )
        .expr_as(
            cast_as_bigint(
                driver,
                Expr::cust("(SELECT COALESCE(SUM(vc.count), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id)"),
            ),
            Alias::new("visits_total"),
        )
        .expr_as(
            cast_as_bigint(
                driver,
                Expr::cust(match driver {
                    DbDriver::Sqlite | DbDriver::Postgres => "(SELECT COALESCE(SUM(vc.count), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id AND vc.potential_bot = false)",
                    DbDriver::Mysql | DbDriver::Maria => "(SELECT COALESCE(SUM(vc.count), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id AND vc.potential_bot = 0)",
                    DbDriver::Mssql => "(SELECT COALESCE(SUM(vc.[count]), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id AND vc.potential_bot = 0)",
                }),
            ),
            Alias::new("non_bot_visits"),
        )
        .from_as(Alias::new("short_urls"), Alias::new("s"))
        .join_as(
            JoinType::LeftJoin,
            Alias::new("domains"),
            Alias::new("d"),
            Expr::col((Alias::new("d"), Alias::new("id")))
                .equals((Alias::new("s"), Alias::new("domain_id"))),
        );
    stmt
}

fn mssql_short_url_select(top_one: bool) -> &'static str {
    if top_one {
        "SELECT TOP 1 s.id, s.original_url, s.long_url_hash, s.short_code, s.date_created, s.valid_since, s.valid_until, s.max_visits, s.import_source, s.import_original_short_code, s.domain_id, d.authority AS domain_authority, s.author_api_key_id, s.title, s.title_was_auto_resolved, s.crawlable, s.forward_query, COALESCE(s.title, N'') AS sort_title, CAST((SELECT COALESCE(SUM(vc.[count]), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id) AS BIGINT) AS visits_total, CAST((SELECT COALESCE(SUM(vc.[count]), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id AND vc.potential_bot = 0) AS BIGINT) AS non_bot_visits FROM short_urls s LEFT JOIN domains d ON d.id = s.domain_id"
    } else {
        "SELECT s.id, s.original_url, s.long_url_hash, s.short_code, s.date_created, s.valid_since, s.valid_until, s.max_visits, s.import_source, s.import_original_short_code, s.domain_id, d.authority AS domain_authority, s.author_api_key_id, s.title, s.title_was_auto_resolved, s.crawlable, s.forward_query, COALESCE(s.title, N'') AS sort_title, CAST((SELECT COALESCE(SUM(vc.[count]), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id) AS BIGINT) AS visits_total, CAST((SELECT COALESCE(SUM(vc.[count]), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id AND vc.potential_bot = 0) AS BIGINT) AS non_bot_visits FROM short_urls s LEFT JOIN domains d ON d.id = s.domain_id"
    }
}

fn map_short_url_row(row: &OwnedRow) -> DbResult<ShortUrlEntity> {
    let hash_bytes = row.get_bytes("long_url_hash")?;
    let mut long_url_hash = [0_u8; 32];
    if hash_bytes.len() == 32 {
        long_url_hash.copy_from_slice(&hash_bytes);
    }
    let max_visits = row.get_opt_i32("max_visits")?.and_then(|v| u64::try_from(v).ok());
    let total_visits = u64::try_from(row.get_i64("visits_total")?.max(0)).unwrap_or(0);
    let non_bots = u64::try_from(row.get_i64("non_bot_visits")?.max(0)).unwrap_or(0);

    Ok(ShortUrlEntity {
        id: row.get_i64("id")?,
        original_url: row.get_string("original_url")?,
        long_url_hash,
        short_code: row.get_string("short_code")?,
        date_created: row.get_dt("date_created")?,
        valid_since: row.get_opt_dt("valid_since")?,
        valid_until: row.get_opt_dt("valid_until")?,
        max_visits,
        import_source: row.get_opt_string("import_source")?,
        import_original_short_code: row.get_opt_string("import_original_short_code")?,
        domain_id: row.get_opt_i64("domain_id")?,
        domain: row.get_opt_string("domain_authority")?,
        author_api_key_id: row.get_opt_i64("author_api_key_id")?,
        title: row.get_opt_string("title")?,
        title_was_auto_resolved: row.get_bool("title_was_auto_resolved")?,
        crawlable: row.get_bool("crawlable")?,
        forward_query: row.get_bool("forward_query")?,
        tags: Vec::new(),
        visits_summary: VisitsSummary::from_total_and_non_bots(total_visits, non_bots),
        has_redirect_rules: false,
    })
}

async fn short_code_in_use_with_lock(
    tx: &mut DbTx<'_>,
    short_code: &str,
    domain_id: Option<i64>,
    mode: ShortUrlMode,
) -> DbResult<bool> {
    let mut stmt = Query::select();
    stmt.column(Alias::new("id")).from(Alias::new("short_urls")).limit(1);
    if mode == ShortUrlMode::Loose {
        stmt.and_where(
            Func::lower(Expr::col(Alias::new("short_code"))).eq(short_code.to_lowercase()),
        );
    } else {
        stmt.and_where(Expr::col(Alias::new("short_code")).eq(short_code));
    }

    let mut mssql_params = vec![MssqlParam::String(short_code.to_string())];
    let mssql_sql = if let Some(dom_id) = domain_id {
        stmt.and_where(Expr::col(Alias::new("domain_id")).eq(dom_id));
        mssql_params.push(MssqlParam::I64(dom_id));
        "SELECT TOP 1 id FROM short_urls WITH (UPDLOCK, HOLDLOCK) WHERE short_code = @P1 AND domain_id = @P2"
    } else {
        stmt.and_where(Expr::col(Alias::new("domain_id")).is_null());
        "SELECT TOP 1 id FROM short_urls WITH (UPDLOCK, HOLDLOCK) WHERE short_code = @P1 AND domain_id IS NULL"
    };

    if matches!(tx.driver(), DbDriver::Postgres | DbDriver::Mysql | DbDriver::Maria) {
        stmt.lock_exclusive();
    }

    let comparison = if mode == ShortUrlMode::Loose {
        mssql_sql.replace("short_code = @P1", "LOWER(short_code) = LOWER(@P1)")
    } else {
        mssql_sql.to_string()
    };
    let found = tx.select_optional(&stmt, &comparison, &mssql_params).await?;
    Ok(found.is_some())
}

async fn attach_tags_tx(
    tx: &mut DbTx<'_>,
    short_url_id: i64,
    normalized_tags: &[String],
) -> DbResult<()> {
    for tag_name in normalized_tags {
        match tx {
            DbTx::Sqlite { tx: t, .. } => {
                sqlx::query("INSERT INTO tags (name) VALUES (?) ON CONFLICT (name) DO NOTHING")
                    .bind(tag_name)
                    .execute(&mut **t)
                    .await?;
            }
            DbTx::Postgres(t) => {
                sqlx::query("INSERT INTO tags (name) VALUES ($1) ON CONFLICT (name) DO NOTHING")
                    .bind(tag_name)
                    .execute(&mut **t)
                    .await?;
            }
            DbTx::Mysql(t) => {
                sqlx::query("INSERT IGNORE INTO tags (name) VALUES (?)")
                    .bind(tag_name)
                    .execute(&mut **t)
                    .await?;
            }
            DbTx::Mssql(conn) => {
                mssql_execute(
                    conn,
                    "IF NOT EXISTS (SELECT 1 FROM tags WITH (UPDLOCK, HOLDLOCK) WHERE [name] = @P1) INSERT INTO tags ([name]) VALUES (@P1)",
                    &[MssqlParam::String(tag_name.clone())],
                )
                .await?;
            }
        }

        let mut find_tag = Query::select();
        find_tag
            .column(Alias::new("id"))
            .from(Alias::new("tags"))
            .and_where(Expr::col(Alias::new("name")).eq(tag_name.as_str()))
            .limit(1);
        let row = tx
            .select_optional(
                &find_tag,
                "SELECT TOP 1 id FROM tags WHERE [name] = @P1",
                &[MssqlParam::String(tag_name.clone())],
            )
            .await?
            .ok_or_else(|| DbError::Pool(format!("tag '{tag_name}' missing after upsert")))?;
        let tag_id = row.get_i64("id")?;

        let mut ins_join = Query::insert();
        ins_join
            .into_table(Alias::new("short_urls_in_tags"))
            .columns([Alias::new("short_url_id"), Alias::new("tag_id")])
            .values_panic([short_url_id.into(), tag_id.into()]);
        tx.insert(
            &ins_join,
            "INSERT INTO short_urls_in_tags (short_url_id, tag_id) VALUES (@P1, @P2)",
            &[MssqlParam::I64(short_url_id), MssqlParam::I64(tag_id)],
        )
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn apply_list_filters(
    stmt: &mut SelectStatement,
    mssql_clauses: &mut Vec<String>,
    mssql_params: &mut Vec<MssqlParam>,
    params: &ListShortUrlsParams,
    api_key: Option<&ApiKey>,
    default_domain: &str,
) {
    if let Some(start) = params.date_range.start_date {
        let n = to_naive_utc(start);
        stmt.and_where(Expr::col((Alias::new("s"), Alias::new("date_created"))).gte(n));
        mssql_params.push(MssqlParam::DateTime(n));
        mssql_clauses.push(format!("s.date_created >= @P{}", mssql_params.len()));
    }
    if let Some(end) = params.date_range.end_date {
        let n = to_naive_utc(end);
        stmt.and_where(Expr::col((Alias::new("s"), Alias::new("date_created"))).lte(n));
        mssql_params.push(MssqlParam::DateTime(n));
        mssql_clauses.push(format!("s.date_created <= @P{}", mssql_params.len()));
    }

    let norm_tags: Vec<String> =
        params.tags.iter().map(|t| normalize_tag(t)).filter(|t| !t.is_empty()).collect();
    let norm_exclude_tags: Vec<String> =
        params.exclude_tags.iter().map(|t| normalize_tag(t)).filter(|t| !t.is_empty()).collect();

    if let Some(term) = params.search_term.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let pattern = escape_like_pattern(term);
        let like_expr = LikeExpr::new(pattern.clone()).escape('\\');
        let include_tag_search = norm_tags.is_empty() || params.tags_mode == TagsMode::Any;

        let matches_default = default_domain.to_lowercase().contains(&term.to_lowercase());
        let mut search_cond = Cond::any()
            .add(
                Func::lower(Expr::col((Alias::new("s"), Alias::new("original_url"))))
                    .like(like_expr.clone()),
            )
            .add(
                Func::lower(Expr::col((Alias::new("s"), Alias::new("short_code"))))
                    .like(like_expr.clone()),
            )
            .add(Func::lower(Expr::cust("COALESCE(s.title, '')")).like(like_expr.clone()))
            .add(Func::lower(Expr::cust("COALESCE(d.authority, '')")).like(like_expr.clone()));
        if include_tag_search {
            let mut tag_like_sub = Query::select();
            tag_like_sub
                .expr(Expr::cust("1"))
                .from_as(Alias::new("short_urls_in_tags"), Alias::new("sit"))
                .join_as(
                    JoinType::InnerJoin,
                    Alias::new("tags"),
                    Alias::new("t"),
                    Expr::col((Alias::new("t"), Alias::new("id")))
                        .equals((Alias::new("sit"), Alias::new("tag_id"))),
                )
                .and_where(
                    Expr::col((Alias::new("sit"), Alias::new("short_url_id")))
                        .equals((Alias::new("s"), Alias::new("id"))),
                )
                .and_where(
                    Func::lower(Expr::col((Alias::new("t"), Alias::new("name")))).like(like_expr),
                );
            search_cond = search_cond.add(Expr::exists(tag_like_sub));
        }
        if matches_default {
            search_cond =
                search_cond.add(Expr::col((Alias::new("s"), Alias::new("domain_id"))).is_null());
        }
        stmt.cond_where(search_cond);

        mssql_params.push(MssqlParam::String(pattern));
        let p_idx = mssql_params.len();
        let mut or_parts = vec![
            format!(r"LOWER(s.original_url) LIKE @P{p_idx} ESCAPE '\'"),
            format!(r"LOWER(s.short_code) LIKE @P{p_idx} ESCAPE '\'"),
            format!(r"LOWER(COALESCE(s.title, N'')) LIKE @P{p_idx} ESCAPE '\'"),
            format!(r"LOWER(COALESCE(d.authority, N'')) LIKE @P{p_idx} ESCAPE '\'"),
        ];
        if matches_default {
            or_parts.push("s.domain_id IS NULL".into());
        }
        if include_tag_search {
            or_parts.push(format!(
                r"EXISTS (SELECT 1 FROM short_urls_in_tags sit INNER JOIN tags t ON t.id = sit.tag_id WHERE sit.short_url_id = s.id AND LOWER(t.[name]) LIKE @P{p_idx} ESCAPE '\')"
            ));
        }
        mssql_clauses.push(format!("({})", or_parts.join(" OR ")));
    }

    if !norm_tags.is_empty() {
        match params.tags_mode {
            TagsMode::Any => {
                let mut exists_sub = Query::select();
                exists_sub
                    .expr(Expr::cust("1"))
                    .from_as(Alias::new("short_urls_in_tags"), Alias::new("sit"))
                    .join_as(
                        JoinType::InnerJoin,
                        Alias::new("tags"),
                        Alias::new("t"),
                        Expr::col((Alias::new("t"), Alias::new("id")))
                            .equals((Alias::new("sit"), Alias::new("tag_id"))),
                    )
                    .and_where(
                        Expr::col((Alias::new("sit"), Alias::new("short_url_id")))
                            .equals((Alias::new("s"), Alias::new("id"))),
                    )
                    .and_where(
                        Expr::col((Alias::new("t"), Alias::new("name")))
                            .is_in(norm_tags.iter().map(String::as_str)),
                    );
                stmt.and_where(Expr::exists(exists_sub));

                let mut phs = Vec::with_capacity(norm_tags.len());
                for tag in &norm_tags {
                    mssql_params.push(MssqlParam::String(tag.clone()));
                    phs.push(format!("@P{}", mssql_params.len()));
                }
                mssql_clauses.push(format!(
                    "EXISTS (SELECT 1 FROM short_urls_in_tags sit INNER JOIN tags t ON t.id = sit.tag_id WHERE sit.short_url_id = s.id AND t.[name] IN ({}))",
                    phs.join(", ")
                ));
            }
            TagsMode::All => {
                for tag in &norm_tags {
                    stmt.and_where(exists_short_url_tag_eq(tag));
                    mssql_params.push(MssqlParam::String(tag.clone()));
                    mssql_clauses.push(format!(
                        "EXISTS (SELECT 1 FROM short_urls_in_tags sit INNER JOIN tags t ON t.id = sit.tag_id WHERE sit.short_url_id = s.id AND t.[name] = @P{})",
                        mssql_params.len()
                    ));
                }
            }
        }
    }

    if !norm_exclude_tags.is_empty() {
        match params.exclude_tags_mode {
            TagsMode::Any => {
                let mut exists_sub = Query::select();
                exists_sub
                    .expr(Expr::cust("1"))
                    .from_as(Alias::new("short_urls_in_tags"), Alias::new("sit"))
                    .join_as(
                        JoinType::InnerJoin,
                        Alias::new("tags"),
                        Alias::new("t"),
                        Expr::col((Alias::new("t"), Alias::new("id")))
                            .equals((Alias::new("sit"), Alias::new("tag_id"))),
                    )
                    .and_where(
                        Expr::col((Alias::new("sit"), Alias::new("short_url_id")))
                            .equals((Alias::new("s"), Alias::new("id"))),
                    )
                    .and_where(
                        Expr::col((Alias::new("t"), Alias::new("name")))
                            .is_in(norm_exclude_tags.iter().map(String::as_str)),
                    );
                stmt.and_where(Expr::exists(exists_sub).not());

                let mut phs = Vec::with_capacity(norm_exclude_tags.len());
                for tag in &norm_exclude_tags {
                    mssql_params.push(MssqlParam::String(tag.clone()));
                    phs.push(format!("@P{}", mssql_params.len()));
                }
                mssql_clauses.push(format!(
                    "NOT EXISTS (SELECT 1 FROM short_urls_in_tags sit INNER JOIN tags t ON t.id = sit.tag_id WHERE sit.short_url_id = s.id AND t.[name] IN ({}))",
                    phs.join(", ")
                ));
            }
            TagsMode::All => {
                let mut all_cond = Cond::all();
                let mut mssql_and_parts = Vec::with_capacity(norm_exclude_tags.len());
                for tag in &norm_exclude_tags {
                    all_cond = all_cond.add(exists_short_url_tag_eq(tag));
                    mssql_params.push(MssqlParam::String(tag.clone()));
                    mssql_and_parts.push(format!(
                        "EXISTS (SELECT 1 FROM short_urls_in_tags sit INNER JOIN tags t ON t.id = sit.tag_id WHERE sit.short_url_id = s.id AND t.[name] = @P{})",
                        mssql_params.len()
                    ));
                }
                stmt.cond_where(all_cond.not());
                mssql_clauses.push(format!("NOT ({})", mssql_and_parts.join(" AND ")));
            }
        }
    }

    if let Some(ref dom) = params.domain {
        if dom == DEFAULT_AUTHORITY {
            stmt.and_where(Expr::col((Alias::new("s"), Alias::new("domain_id"))).is_null());
            mssql_clauses.push("s.domain_id IS NULL".to_string());
        } else {
            stmt.and_where(Expr::col((Alias::new("d"), Alias::new("authority"))).eq(dom.as_str()));
            mssql_params.push(MssqlParam::String(dom.clone()));
            mssql_clauses.push(format!("d.authority = @P{}", mssql_params.len()));
        }
    }

    if params.exclude_max_visits_reached {
        stmt.cond_where(
            Cond::any()
                .add(Expr::col((Alias::new("s"), Alias::new("max_visits"))).is_null())
                .add(Expr::cust(
                    "s.max_visits > (SELECT COALESCE(SUM(vc.count), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id)",
                )),
        );
        mssql_clauses.push(
            "(s.max_visits IS NULL OR s.max_visits > (SELECT COALESCE(SUM(vc.[count]), 0) FROM short_url_visits_counts vc WHERE vc.short_url_id = s.id))".to_string(),
        );
    }

    if params.exclude_past_valid_until {
        let now = to_naive_utc(Utc::now());
        stmt.cond_where(
            Cond::any()
                .add(Expr::col((Alias::new("s"), Alias::new("valid_until"))).is_null())
                .add(Expr::col((Alias::new("s"), Alias::new("valid_until"))).gte(now)),
        );
        mssql_params.push(MssqlParam::DateTime(now));
        mssql_clauses
            .push(format!("(s.valid_until IS NULL OR s.valid_until >= @P{})", mssql_params.len()));
    }

    if let Some(ref ak_name) = params.api_key_name {
        let mut ak_sub = Query::select();
        ak_sub
            .expr(Expr::cust("1"))
            .from_as(Alias::new("api_keys"), Alias::new("ak"))
            .and_where(
                Expr::col((Alias::new("ak"), Alias::new("id")))
                    .equals((Alias::new("s"), Alias::new("author_api_key_id"))),
            )
            .and_where(Expr::col((Alias::new("ak"), Alias::new("name"))).eq(ak_name.as_str()));
        stmt.and_where(Expr::exists(ak_sub));
        mssql_params.push(MssqlParam::String(ak_name.clone()));
        mssql_clauses.push(format!(
            "EXISTS (SELECT 1 FROM api_keys ak WHERE ak.id = s.author_api_key_id AND ak.[name] = @P{})",
            mssql_params.len()
        ));
    }

    apply_api_key_scope_sea(stmt, "s", api_key);
    append_api_key_scope_mssql(mssql_clauses, mssql_params, "s", api_key);
}

fn exists_short_url_tag_eq(tag: &str) -> SimpleExpr {
    let mut sub = Query::select();
    sub.expr(Expr::cust("1"))
        .from_as(Alias::new("short_urls_in_tags"), Alias::new("sit"))
        .join_as(
            JoinType::InnerJoin,
            Alias::new("tags"),
            Alias::new("t"),
            Expr::col((Alias::new("t"), Alias::new("id")))
                .equals((Alias::new("sit"), Alias::new("tag_id"))),
        )
        .and_where(
            Expr::col((Alias::new("sit"), Alias::new("short_url_id")))
                .equals((Alias::new("s"), Alias::new("id"))),
        )
        .and_where(Expr::col((Alias::new("t"), Alias::new("name"))).eq(tag));
    Expr::exists(sub)
}
