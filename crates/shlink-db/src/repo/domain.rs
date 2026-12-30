use sea_query::{Alias, Expr, Order, Query};
use shlink_core::{ApiKey, CoreError, DomainEntity, NotFoundRedirects, normalize_domain_authority};

use crate::dialect::{DbRowAccess, MssqlParam, mssql_execute};
use crate::error::{DbError, DbResult};
use crate::pool::DatabasePool;
use crate::repo::common::{DbTx, OwnedRow};

#[derive(Clone)]
pub struct DomainRepo {
    pool: DatabasePool,
}

impl DomainRepo {
    #[must_use]
    pub const fn new(pool: DatabasePool) -> Self {
        Self { pool }
    }

    /// List domains that have at least one short URL or any custom not-found redirect configured,
    /// scoped by API key roles (`DOMAIN_SPECIFIC`, `AUTHORED_SHORT_URLS`).
    pub async fn list_domains(&self, api_key: Option<&ApiKey>) -> DbResult<Vec<DomainEntity>> {
        let mut stmt = Query::select();
        stmt.columns([
            Alias::new("id"),
            Alias::new("authority"),
            Alias::new("base_url_redirect"),
            Alias::new("regular_not_found_redirect"),
            Alias::new("invalid_short_url_redirect"),
        ])
        .from_as(Alias::new("domains"), Alias::new("d"))
        .order_by(Alias::new("authority"), Order::Asc);

        let mut mssql_clauses = Vec::new();
        let mut mssql_params = Vec::new();

        if let Some(key) = api_key {
            if let Some((dom_id, authority)) = key.domain_role_scope() {
                match dom_id {
                    Some(id) => {
                        stmt.and_where(Expr::col((Alias::new("d"), Alias::new("id"))).eq(id));
                        mssql_params.push(MssqlParam::I64(id));
                        mssql_clauses.push(format!("d.id = @P{}", mssql_params.len()));
                    }
                    None => {
                        if let Some(auth) = authority {
                            stmt.and_where(
                                Expr::col((Alias::new("d"), Alias::new("authority"))).eq(auth),
                            );
                            mssql_params.push(MssqlParam::String(auth.to_string()));
                            mssql_clauses.push(format!("d.authority = @P{}", mssql_params.len()));
                        } else {
                            stmt.and_where(Expr::cust("1 = 0"));
                            mssql_clauses.push("1 = 0".to_string());
                        }
                    }
                }
            }

            if key.is_authored_only() {
                let mut sub = Query::select();
                sub.expr(Expr::cust("1"))
                    .from_as(Alias::new("short_urls"), Alias::new("s"))
                    .and_where(
                        Expr::col((Alias::new("s"), Alias::new("domain_id")))
                            .equals((Alias::new("d"), Alias::new("id"))),
                    )
                    .and_where(
                        Expr::col((Alias::new("s"), Alias::new("author_api_key_id"))).eq(key.id),
                    );
                stmt.and_where(Expr::exists(sub));
                mssql_params.push(MssqlParam::I64(key.id));
                mssql_clauses.push(format!(
                    "EXISTS (SELECT 1 FROM short_urls s WHERE s.domain_id = d.id AND s.author_api_key_id = @P{})",
                    mssql_params.len()
                ));
            } else {
                stmt.and_where(Expr::cust(
                    "(EXISTS (SELECT 1 FROM short_urls s WHERE s.domain_id = d.id) OR d.base_url_redirect IS NOT NULL OR d.regular_not_found_redirect IS NOT NULL OR d.invalid_short_url_redirect IS NOT NULL)",
                ));
                mssql_clauses.push(
                    "(EXISTS (SELECT 1 FROM short_urls s WHERE s.domain_id = d.id) OR d.base_url_redirect IS NOT NULL OR d.regular_not_found_redirect IS NOT NULL OR d.invalid_short_url_redirect IS NOT NULL)".to_string(),
                );
            }
        } else {
            stmt.and_where(Expr::cust(
                "(EXISTS (SELECT 1 FROM short_urls s WHERE s.domain_id = d.id) OR d.base_url_redirect IS NOT NULL OR d.regular_not_found_redirect IS NOT NULL OR d.invalid_short_url_redirect IS NOT NULL)",
            ));
            mssql_clauses.push(
                "(EXISTS (SELECT 1 FROM short_urls s WHERE s.domain_id = d.id) OR d.base_url_redirect IS NOT NULL OR d.regular_not_found_redirect IS NOT NULL OR d.invalid_short_url_redirect IS NOT NULL)".to_string(),
            );
        }

        let where_sql = if mssql_clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", mssql_clauses.join(" AND "))
        };
        let mssql_sql = format!(
            "SELECT d.id, d.authority, d.base_url_redirect, d.regular_not_found_redirect, d.invalid_short_url_redirect FROM domains d{where_sql} ORDER BY d.authority ASC"
        );

        let rows = self.pool.select_all(&stmt, &mssql_sql, &mssql_params).await?;
        rows.iter().map(map_domain_row).collect()
    }

    pub async fn find_by_authority(
        &self,
        authority: &str,
        api_key: Option<&ApiKey>,
    ) -> DbResult<Option<DomainEntity>> {
        let auth = normalize_domain_authority(authority);
        if auth.is_empty() {
            return Ok(None);
        }

        let mut stmt = Query::select();
        stmt.columns([
            Alias::new("id"),
            Alias::new("authority"),
            Alias::new("base_url_redirect"),
            Alias::new("regular_not_found_redirect"),
            Alias::new("invalid_short_url_redirect"),
        ])
        .from_as(Alias::new("domains"), Alias::new("d"))
        .and_where(Expr::col((Alias::new("d"), Alias::new("authority"))).eq(auth.as_str()))
        .limit(1);

        let mut mssql_params = vec![MssqlParam::String(auth.clone())];
        let mut mssql_clauses = vec!["d.authority = @P1".to_string()];

        if let Some(key) = api_key {
            if let Some((dom_id, role_auth)) = key.domain_role_scope() {
                match dom_id {
                    Some(id) => {
                        stmt.and_where(Expr::col((Alias::new("d"), Alias::new("id"))).eq(id));
                        mssql_params.push(MssqlParam::I64(id));
                        mssql_clauses.push(format!("d.id = @P{}", mssql_params.len()));
                    }
                    None => {
                        if let Some(ra) = role_auth {
                            stmt.and_where(
                                Expr::col((Alias::new("d"), Alias::new("authority"))).eq(ra),
                            );
                            mssql_params.push(MssqlParam::String(ra.to_string()));
                            mssql_clauses.push(format!("d.authority = @P{}", mssql_params.len()));
                        } else {
                            return Ok(None);
                        }
                    }
                }
            }
            if key.is_authored_only() {
                let mut sub = Query::select();
                sub.expr(Expr::cust("1"))
                    .from_as(Alias::new("short_urls"), Alias::new("s"))
                    .and_where(
                        Expr::col((Alias::new("s"), Alias::new("domain_id")))
                            .equals((Alias::new("d"), Alias::new("id"))),
                    )
                    .and_where(
                        Expr::col((Alias::new("s"), Alias::new("author_api_key_id"))).eq(key.id),
                    );
                stmt.and_where(Expr::exists(sub));
                mssql_params.push(MssqlParam::I64(key.id));
                mssql_clauses.push(format!(
                    "EXISTS (SELECT 1 FROM short_urls s WHERE s.domain_id = d.id AND s.author_api_key_id = @P{})",
                    mssql_params.len()
                ));
            }
        }

        let mssql_sql = format!(
            "SELECT TOP 1 d.id, d.authority, d.base_url_redirect, d.regular_not_found_redirect, d.invalid_short_url_redirect FROM domains d WHERE {}",
            mssql_clauses.join(" AND ")
        );

        let row = self.pool.select_optional(&stmt, &mssql_sql, &mssql_params).await?;
        row.as_ref().map(map_domain_row).transpose()
    }

    pub async fn get_or_create(&self, authority: &str) -> DbResult<DomainEntity> {
        let auth = normalize_domain_authority(authority);
        if auth.is_empty() {
            return Err(DbError::Core(CoreError::InvalidArgument(
                "domain authority cannot be empty".to_string(),
            )));
        }

        if let Some(existing) = self.find_by_authority(&auth, None).await? {
            return Ok(existing);
        }

        let mut tx = self.pool.begin_tx().await?;
        match &mut tx {
            DbTx::Sqlite { tx: t, .. } => {
                sqlx::query(
                    "INSERT INTO domains (authority) VALUES (?) ON CONFLICT (authority) DO NOTHING",
                )
                .bind(&auth)
                .execute(&mut **t)
                .await?;
            }
            DbTx::Postgres(t) => {
                sqlx::query("INSERT INTO domains (authority) VALUES ($1) ON CONFLICT (authority) DO NOTHING")
                    .bind(&auth)
                    .execute(&mut **t)
                    .await?;
            }
            DbTx::Mysql(t) => {
                sqlx::query("INSERT IGNORE INTO domains (authority) VALUES (?)")
                    .bind(&auth)
                    .execute(&mut **t)
                    .await?;
            }
            DbTx::Mssql(conn) => {
                mssql_execute(
                    conn,
                    "IF NOT EXISTS (SELECT 1 FROM domains WITH (UPDLOCK, HOLDLOCK) WHERE authority = @P1) INSERT INTO domains (authority) VALUES (@P1)",
                    &[MssqlParam::String(auth.clone())],
                )
                .await?;
            }
        }
        tx.commit().await?;

        self.find_by_authority(&auth, None)
            .await?
            .ok_or_else(|| DbError::Core(CoreError::DomainNotFoundByAuthority(auth)))
    }

    pub async fn set_redirects(
        &self,
        authority: &str,
        redirects: &NotFoundRedirects,
        api_key: Option<&ApiKey>,
    ) -> DbResult<DomainEntity> {
        self.patch_redirects(authority, api_key, |_| redirects.clone()).await
    }

    pub async fn patch_redirects(
        &self,
        authority: &str,
        api_key: Option<&ApiKey>,
        merge: impl FnOnce(NotFoundRedirects) -> NotFoundRedirects,
    ) -> DbResult<DomainEntity> {
        let auth = normalize_domain_authority(authority);
        if auth.is_empty() {
            return Err(CoreError::DomainNotFoundByAuthority(authority.to_string()).into());
        }
        if let Some(key) = api_key
            && let Some((dom_id, role_auth)) = key.domain_role_scope()
        {
            let allowed = match role_auth {
                Some(ra) => ra == auth,
                None => false,
            };
            if !allowed {
                return Err(DbError::Core(CoreError::DomainNotFoundByAuthority(auth)));
            }
            if let Some(id) = dom_id
                && let Some(found) = self.find_by_authority(&auth, None).await?
                && found.id != id
            {
                return Err(DbError::Core(CoreError::DomainNotFoundByAuthority(auth)));
            }
        }

        let domain = if api_key.is_some_and(ApiKey::is_authored_only) {
            self.find_by_authority(&auth, api_key)
                .await?
                .ok_or_else(|| DbError::Core(CoreError::DomainNotFoundByAuthority(auth.clone())))?
        } else {
            self.get_or_create(&auth).await?
        };

        let mut tx = self.pool.begin_tx().await?;
        let mut read = Query::select();
        read.column(sea_query::Asterisk)
            .from(Alias::new("domains"))
            .and_where(Expr::col(Alias::new("id")).eq(domain.id));
        if tx.driver() != shlink_core::DbDriver::Sqlite {
            read.lock_exclusive();
        }
        let row = tx
            .select_optional(
                &read,
                "SELECT * FROM domains WITH (UPDLOCK,HOLDLOCK) WHERE id=@P1",
                &[MssqlParam::I64(domain.id)],
            )
            .await?
            .ok_or_else(|| CoreError::DomainNotFoundByAuthority(auth.clone()))?;
        if let Some(key) = api_key.filter(|k| k.is_authored_only()) {
            let mut owned = Query::select();
            owned
                .column(Alias::new("id"))
                .from(Alias::new("short_urls"))
                .and_where(Expr::col(Alias::new("domain_id")).eq(domain.id))
                .and_where(Expr::col(Alias::new("author_api_key_id")).eq(key.id))
                .limit(1);
            if tx.driver() != shlink_core::DbDriver::Sqlite {
                owned.lock_exclusive();
            }
            let match_row=tx.select_optional(
                &owned,
                "SELECT TOP 1 id FROM short_urls WITH (UPDLOCK,HOLDLOCK) WHERE domain_id=@P1 AND author_api_key_id=@P2",
                &[MssqlParam::I64(domain.id),MssqlParam::I64(key.id)],
            ).await?;
            if match_row.is_none() {
                return Err(CoreError::DomainNotFoundByAuthority(auth).into());
            }
        }
        let redirects = merge(map_domain_row(&row)?.redirects);
        let mut update_stmt = Query::update();
        update_stmt
            .table(Alias::new("domains"))
            .value(Alias::new("base_url_redirect"), redirects.base_url_redirect.clone())
            .value(Alias::new("regular_not_found_redirect"), redirects.regular_404_redirect.clone())
            .value(
                Alias::new("invalid_short_url_redirect"),
                redirects.invalid_short_url_redirect.clone(),
            )
            .and_where(Expr::col(Alias::new("id")).eq(domain.id));

        tx.update(
                &update_stmt,
                "UPDATE domains SET base_url_redirect = @P1, regular_not_found_redirect = @P2, invalid_short_url_redirect = @P3 WHERE id = @P4",
                &[
                    MssqlParam::OptString(redirects.base_url_redirect.clone()),
                    MssqlParam::OptString(redirects.regular_404_redirect.clone()),
                    MssqlParam::OptString(redirects.invalid_short_url_redirect.clone()),
                    MssqlParam::I64(domain.id),
                ],
            )
            .await?;

        tx.commit().await?;
        Ok(DomainEntity { id: domain.id, authority: domain.authority, redirects })
    }

    pub async fn exists(&self, authority: &str, api_key: Option<&ApiKey>) -> DbResult<bool> {
        Ok(self.find_by_authority(authority, api_key).await?.is_some())
    }
}

fn map_domain_row(row: &OwnedRow) -> DbResult<DomainEntity> {
    Ok(DomainEntity {
        id: row.get_i64("id")?,
        authority: row.get_string("authority")?,
        redirects: NotFoundRedirects::new(
            row.get_opt_string("base_url_redirect")?,
            row.get_opt_string("regular_not_found_redirect")?,
            row.get_opt_string("invalid_short_url_redirect")?,
        ),
    })
}
