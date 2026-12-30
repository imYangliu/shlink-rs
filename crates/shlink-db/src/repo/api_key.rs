use std::collections::HashMap;

use chrono::Utc;
use sea_query::{Alias, Expr, Order, Query};
use shlink_core::{ApiKey, ApiKeyMeta, CoreError, Role, RoleDefinition, hash_api_key};

use crate::dialect::{DbRowAccess, MssqlParam, to_naive_utc};
use crate::error::{DbError, DbResult};
use crate::pool::DatabasePool;
use crate::repo::common::{OwnedRow, is_unique_violation};

#[derive(Clone)]
pub struct ApiKeyRepo {
    pool: DatabasePool,
}

impl ApiKeyRepo {
    #[must_use]
    pub const fn new(pool: DatabasePool) -> Self {
        Self { pool }
    }

    /// Create the initial API key only if zero API keys exist in `api_keys`.
    pub async fn create_initial(&self, raw_key: &str) -> DbResult<Option<ApiKey>> {
        let mut tx = self.pool.begin_tx().await?;

        tx.lock_link(None).await?;
        let mut check_stmt = Query::select();
        check_stmt.column(Alias::new("id")).from(Alias::new("api_keys")).limit(1);
        let mssql_check = "SELECT TOP 1 id FROM api_keys WITH (UPDLOCK, HOLDLOCK)";
        let existing = tx.select_optional(&check_stmt, mssql_check, &[]).await?;
        if existing.is_some() {
            tx.commit().await?;
            return Ok(None);
        }

        let meta = ApiKeyMeta::from_params(Some(raw_key.to_string()), None, None, Vec::new());
        let mut insert_stmt = Query::insert();
        insert_stmt
            .into_table(Alias::new("api_keys"))
            .columns([
                Alias::new("key"),
                Alias::new("name"),
                Alias::new("expiration_date"),
                Alias::new("enabled"),
            ])
            .values_panic([
                meta.hashed_key.clone().into(),
                Some(meta.name.clone()).into(),
                meta.expiration_date.map(to_naive_utc).into(),
                true.into(),
            ]);

        let mssql_insert = "INSERT INTO api_keys ([key], [name], expiration_date, enabled) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3, @P4)";
        let mssql_params = [
            MssqlParam::String(meta.hashed_key.clone()),
            MssqlParam::OptString(Some(meta.name.clone())),
            MssqlParam::OptDateTime(meta.expiration_date.map(to_naive_utc)),
            MssqlParam::Bool(true),
        ];

        let id = tx.insert_returning_id(&insert_stmt, mssql_insert, &mssql_params).await?;
        tx.commit().await?;

        Ok(Some(ApiKey {
            id,
            key: meta.hashed_key,
            name: Some(meta.name),
            expiration_date: meta.expiration_date,
            enabled: true,
            roles: Vec::new(),
        }))
    }

    /// Create a new API key with its roles.
    pub async fn create(&self, meta: &ApiKeyMeta) -> DbResult<ApiKey> {
        let mut tx = self.pool.begin_tx().await?;

        let mut check_name = Query::select();
        check_name
            .column(Alias::new("id"))
            .from(Alias::new("api_keys"))
            .and_where(Expr::col(Alias::new("name")).eq(meta.name.as_str()))
            .limit(1);
        let existing = tx
            .select_optional(
                &check_name,
                "SELECT TOP 1 id FROM api_keys WITH (UPDLOCK, HOLDLOCK) WHERE [name] = @P1",
                &[MssqlParam::String(meta.name.clone())],
            )
            .await?;
        if existing.is_some() {
            let _ = tx.rollback().await;
            return Err(DbError::Core(CoreError::ApiKeyConflict(meta.name.clone())));
        }

        let mut insert_stmt = Query::insert();
        insert_stmt
            .into_table(Alias::new("api_keys"))
            .columns([
                Alias::new("key"),
                Alias::new("name"),
                Alias::new("expiration_date"),
                Alias::new("enabled"),
            ])
            .values_panic([
                meta.hashed_key.clone().into(),
                Some(meta.name.clone()).into(),
                meta.expiration_date.map(to_naive_utc).into(),
                true.into(),
            ]);

        let mssql_insert = "INSERT INTO api_keys ([key], [name], expiration_date, enabled) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3, @P4)";
        let mssql_params = [
            MssqlParam::String(meta.hashed_key.clone()),
            MssqlParam::OptString(Some(meta.name.clone())),
            MssqlParam::OptDateTime(meta.expiration_date.map(to_naive_utc)),
            MssqlParam::Bool(true),
        ];

        let id = match tx.insert_returning_id(&insert_stmt, mssql_insert, &mssql_params).await {
            Ok(id) => id,
            Err(e) if is_unique_violation(&e) => {
                let _ = tx.rollback().await;
                return Err(DbError::Core(CoreError::ApiKeyConflict(meta.name.clone())));
            }
            Err(e) => {
                let _ = tx.rollback().await;
                return Err(e);
            }
        };

        for role in &meta.roles {
            let meta_json = serde_json::to_string(&role.meta)?;
            let mut role_insert = Query::insert();
            role_insert
                .into_table(Alias::new("api_key_roles"))
                .columns([Alias::new("role_name"), Alias::new("meta"), Alias::new("api_key_id")])
                .values_panic([role.role.as_str().into(), meta_json.clone().into(), id.into()]);
            tx.insert(
                &role_insert,
                "INSERT INTO api_key_roles (role_name, meta, api_key_id) VALUES (@P1, @P2, @P3)",
                &[
                    MssqlParam::String(role.role.as_str().to_string()),
                    MssqlParam::String(meta_json),
                    MssqlParam::I64(id),
                ],
            )
            .await?;
        }

        tx.commit().await?;

        Ok(ApiKey {
            id,
            key: meta.hashed_key.clone(),
            name: Some(meta.name.clone()),
            expiration_date: meta.expiration_date,
            enabled: true,
            roles: meta.roles.clone(),
        })
    }

    pub async fn find_by_raw_key(&self, raw_key: &str) -> DbResult<Option<ApiKey>> {
        let hashed = hash_api_key(raw_key);
        let mut stmt = Query::select();
        for col in ["id", "key", "name", "expiration_date", "enabled"] {
            stmt.column((Alias::new("k"), Alias::new(col)));
        }
        stmt.columns([Alias::new("role_name"), Alias::new("meta")])
            .from_as(Alias::new("api_keys"), Alias::new("k"))
            .left_join(
                Alias::new("api_key_roles"),
                Expr::col((Alias::new("k"), Alias::new("id"))).equals(Alias::new("api_key_id")),
            )
            .and_where(Expr::col((Alias::new("k"), Alias::new("key"))).eq(hashed.as_str()));
        let rows=self.pool.select_all(&stmt,"SELECT k.id,k.[key],k.[name],k.expiration_date,k.enabled,r.role_name,r.meta FROM api_keys k LEFT JOIN api_key_roles r ON k.id=r.api_key_id WHERE k.[key]=@P1",&[MssqlParam::String(hashed)]).await?;
        let Some(row) = rows.first() else { return Ok(None) };
        let mut key = map_api_key_row(row)?;
        for row in &rows {
            if let Some(name) = row.get_opt_string("role_name")? {
                key.roles.push(parse_role(&name, &row.get_string("meta")?)?);
            }
        }
        Ok(Some(key))
    }

    /// Redact historical bootstrap credentials without touching unrelated names.
    pub async fn redact_legacy_names(&self) -> DbResult<()> {
        for row in self
            .pool
            .select_all(
                &base_api_key_select(),
                "SELECT id,[key],[name],expiration_date,enabled FROM api_keys",
                &[],
            )
            .await?
        {
            let key = map_api_key_row(&row)?;
            if let Some(name) = key.name
                && hash_api_key(&name) == key.key
            {
                let label = format!("redacted-{}-{}", key.id, &key.key[..12]);
                let mut q = Query::update();
                q.table(Alias::new("api_keys"))
                    .value(Alias::new("name"), label.clone())
                    .and_where(Expr::col(Alias::new("id")).eq(key.id))
                    .and_where(Expr::col(Alias::new("name")).eq(name.clone()));
                self.pool
                    .update_query(
                        &q,
                        "UPDATE api_keys SET [name]=@P1 WHERE id=@P2 AND [name]=@P3",
                        &[
                            MssqlParam::String(label),
                            MssqlParam::I64(key.id),
                            MssqlParam::String(name),
                        ],
                    )
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn find_by_name(&self, name: &str) -> DbResult<Option<ApiKey>> {
        let mut stmt = base_api_key_select();
        stmt.and_where(Expr::col(Alias::new("name")).eq(name)).limit(1);

        let row = self
            .pool
            .select_optional(
                &stmt,
                "SELECT TOP 1 id, [key], [name], expiration_date, enabled FROM api_keys WHERE [name] = @P1",
                &[MssqlParam::String(name.to_string())],
            )
            .await?;

        match row {
            Some(r) => {
                let mut key = map_api_key_row(&r)?;
                key.roles = self.load_roles_for_key(key.id).await?;
                Ok(Some(key))
            }
            None => Ok(None),
        }
    }

    pub async fn list(&self, enabled_only: bool) -> DbResult<Vec<ApiKey>> {
        let mut stmt = base_api_key_select();
        let mut mssql_params = Vec::new();
        let mssql_sql = if enabled_only {
            let now = to_naive_utc(Utc::now());
            stmt.and_where(Expr::col(Alias::new("enabled")).eq(true)).and_where(
                Expr::col(Alias::new("expiration_date"))
                    .is_null()
                    .or(Expr::col(Alias::new("expiration_date")).gt(now)),
            );
            mssql_params.push(MssqlParam::Bool(true));
            mssql_params.push(MssqlParam::DateTime(now));
            "SELECT id, [key], [name], expiration_date, enabled FROM api_keys WHERE enabled = @P1 AND (expiration_date IS NULL OR expiration_date > @P2) ORDER BY id ASC"
        } else {
            "SELECT id, [key], [name], expiration_date, enabled FROM api_keys ORDER BY id ASC"
        };
        stmt.order_by(Alias::new("id"), Order::Asc);

        let rows = self.pool.select_all(&stmt, mssql_sql, &mssql_params).await?;
        let mut keys = Vec::with_capacity(rows.len());
        for r in rows {
            keys.push(map_api_key_row(&r)?);
        }

        if keys.is_empty() {
            return Ok(keys);
        }

        let ids: Vec<i64> = keys.iter().map(|k| k.id).collect();
        let mut roles_map = self.load_roles_for_keys(&ids).await?;
        for key in &mut keys {
            if let Some(roles) = roles_map.remove(&key.id) {
                key.roles = roles;
            }
        }
        Ok(keys)
    }

    pub async fn disable_by_name(&self, name: &str) -> DbResult<ApiKey> {
        let mut update_stmt = Query::update();
        update_stmt
            .table(Alias::new("api_keys"))
            .value(Alias::new("enabled"), false)
            .and_where(Expr::col(Alias::new("name")).eq(name));

        let affected = self
            .pool
            .update_query(
                &update_stmt,
                "UPDATE api_keys SET enabled = @P1 WHERE [name] = @P2",
                &[MssqlParam::Bool(false), MssqlParam::String(name.to_string())],
            )
            .await?;

        if affected == 0 {
            return Err(DbError::Core(CoreError::ApiKeyNotFound(name.to_string())));
        }

        self.find_by_name(name)
            .await?
            .ok_or_else(|| DbError::Core(CoreError::ApiKeyNotFound(name.to_string())))
    }

    pub async fn rename(&self, old_name: &str, new_name: &str) -> DbResult<ApiKey> {
        let existing = self
            .find_by_name(old_name)
            .await?
            .ok_or_else(|| DbError::Core(CoreError::ApiKeyNotFound(old_name.to_string())))?;

        if hash_api_key(new_name.trim()) == existing.key {
            return Err(
                CoreError::InvalidArgument("Cannot use the API key as its label".into()).into()
            );
        }
        if old_name == new_name {
            return Ok(existing);
        }

        if self.find_by_name(new_name).await?.is_some() {
            return Err(DbError::Core(CoreError::ApiKeyConflict(new_name.to_string())));
        }

        let mut update_stmt = Query::update();
        update_stmt
            .table(Alias::new("api_keys"))
            .value(Alias::new("name"), Some(new_name))
            .and_where(Expr::col(Alias::new("id")).eq(existing.id));

        if let Err(e) = self
            .pool
            .update_query(
                &update_stmt,
                "UPDATE api_keys SET [name] = @P1 WHERE id = @P2",
                &[MssqlParam::OptString(Some(new_name.to_string())), MssqlParam::I64(existing.id)],
            )
            .await
        {
            if is_unique_violation(&e) {
                return Err(DbError::Core(CoreError::ApiKeyConflict(new_name.to_string())));
            }
            return Err(e);
        }

        self.find_by_name(new_name)
            .await?
            .ok_or_else(|| DbError::Core(CoreError::ApiKeyNotFound(new_name.to_string())))
    }

    pub async fn delete_by_name(&self, name: &str) -> DbResult<()> {
        let mut del_stmt = Query::delete();
        del_stmt
            .from_table(Alias::new("api_keys"))
            .and_where(Expr::col(Alias::new("name")).eq(name));

        let affected = self
            .pool
            .delete_query(
                &del_stmt,
                "DELETE FROM api_keys WHERE [name] = @P1",
                &[MssqlParam::String(name.to_string())],
            )
            .await?;

        if affected == 0 {
            return Err(DbError::Core(CoreError::ApiKeyNotFound(name.to_string())));
        }
        Ok(())
    }

    async fn load_roles_for_key(&self, api_key_id: i64) -> DbResult<Vec<RoleDefinition>> {
        let mut map = self.load_roles_for_keys(&[api_key_id]).await?;
        Ok(map.remove(&api_key_id).unwrap_or_default())
    }

    async fn load_roles_for_keys(
        &self,
        api_key_ids: &[i64],
    ) -> DbResult<HashMap<i64, Vec<RoleDefinition>>> {
        if api_key_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let mut stmt = Query::select();
        stmt.columns([Alias::new("api_key_id"), Alias::new("role_name"), Alias::new("meta")])
            .from(Alias::new("api_key_roles"))
            .and_where(Expr::col(Alias::new("api_key_id")).is_in(api_key_ids.iter().copied()))
            .order_by(Alias::new("id"), Order::Asc);

        let placeholders: Vec<String> = (1..=api_key_ids.len()).map(|i| format!("@P{i}")).collect();
        let mssql_sql = format!(
            "SELECT api_key_id, role_name, meta FROM api_key_roles WHERE api_key_id IN ({}) ORDER BY id ASC",
            placeholders.join(", ")
        );
        let mssql_params: Vec<MssqlParam> =
            api_key_ids.iter().copied().map(MssqlParam::I64).collect();

        let rows = self.pool.select_all(&stmt, &mssql_sql, &mssql_params).await?;
        let mut grouped: HashMap<i64, Vec<RoleDefinition>> = HashMap::new();
        for row in rows {
            let api_key_id = row.get_i64("api_key_id")?;
            let role_name = row.get_string("role_name")?;
            let meta_raw = row.get_string("meta")?;
            grouped.entry(api_key_id).or_default().push(parse_role(&role_name, &meta_raw)?);
        }
        Ok(grouped)
    }
}

fn base_api_key_select() -> sea_query::SelectStatement {
    let mut stmt = Query::select();
    stmt.columns([
        Alias::new("id"),
        Alias::new("key"),
        Alias::new("name"),
        Alias::new("expiration_date"),
        Alias::new("enabled"),
    ])
    .from(Alias::new("api_keys"));
    stmt
}

fn map_api_key_row(row: &OwnedRow) -> DbResult<ApiKey> {
    Ok(ApiKey {
        id: row.get_i64("id")?,
        key: row.get_string("key")?,
        name: row.get_opt_string("name")?,
        expiration_date: row.get_opt_dt("expiration_date")?,
        enabled: row.get_bool("enabled")?,
        roles: Vec::new(),
    })
}

fn parse_role(name: &str, raw: &str) -> DbResult<RoleDefinition> {
    let role = Role::from_str_opt(name).ok_or(CoreError::InvalidApiKey)?;
    let def = RoleDefinition {
        role,
        meta: serde_json::from_str(raw).map_err(|_| CoreError::InvalidApiKey)?,
    };
    if role == Role::DomainSpecific
        && (def.domain_id().is_none() || def.domain_authority().is_none_or(str::is_empty))
    {
        return Err(CoreError::InvalidApiKey.into());
    }
    Ok(def)
}
