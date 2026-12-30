use std::collections::HashMap;

use sea_query::{Alias, Expr, JoinType, Order, Query};
use shlink_core::{
    RedirectCondition, RedirectConditionType, SetShortUrlRedirectRule, ShortUrlRedirectRule,
};

use crate::dialect::{DbRowAccess, MssqlParam};
use crate::error::DbResult;
use crate::pool::DatabasePool;

#[derive(Clone)]
pub struct RedirectRuleRepo {
    pool: DatabasePool,
}

impl RedirectRuleRepo {
    #[must_use]
    pub const fn new(pool: DatabasePool) -> Self {
        Self { pool }
    }

    #[allow(clippy::too_many_lines)]
    pub async fn list_rules(&self, short_url_id: i64) -> DbResult<Vec<ShortUrlRedirectRule>> {
        let mut rule_stmt = Query::select();
        rule_stmt
            .columns([Alias::new("id"), Alias::new("priority"), Alias::new("long_url")])
            .from(Alias::new("short_url_redirect_rules"))
            .and_where(Expr::col(Alias::new("short_url_id")).eq(short_url_id))
            .order_by(Alias::new("priority"), Order::Asc)
            .order_by(Alias::new("id"), Order::Asc);

        let rule_rows = self
            .pool
            .select_all(
                &rule_stmt,
                "SELECT id, priority, long_url FROM short_url_redirect_rules WHERE short_url_id = @P1 ORDER BY priority ASC, id ASC",
                &[MssqlParam::I64(short_url_id)],
            )
            .await?;

        if rule_rows.is_empty() {
            return Ok(Vec::new());
        }

        let mut rules: Vec<(i64, ShortUrlRedirectRule)> = Vec::with_capacity(rule_rows.len());
        let mut rule_ids = Vec::with_capacity(rule_rows.len());
        for row in rule_rows {
            let id = row.get_i64("id")?;
            let priority = row.get_i32("priority")?;
            let long_url = row.get_string("long_url")?;
            rule_ids.push(id);
            rules.push((id, ShortUrlRedirectRule { priority, long_url, conditions: Vec::new() }));
        }

        let mut cond_stmt = Query::select();
        cond_stmt
            .column((Alias::new("j"), Alias::new("short_url_redirect_rule_id")))
            .column((Alias::new("c"), Alias::new("type")))
            .column((Alias::new("c"), Alias::new("match_key")))
            .column((Alias::new("c"), Alias::new("match_value")))
            .from_as(Alias::new("redirect_conditions_in_short_url_redirect_rules"), Alias::new("j"))
            .join_as(
                JoinType::InnerJoin,
                Alias::new("redirect_conditions"),
                Alias::new("c"),
                Expr::col((Alias::new("c"), Alias::new("id")))
                    .equals((Alias::new("j"), Alias::new("redirect_condition_id"))),
            )
            .and_where(
                Expr::col((Alias::new("j"), Alias::new("short_url_redirect_rule_id")))
                    .is_in(rule_ids.iter().copied()),
            )
            .order_by((Alias::new("c"), Alias::new("id")), Order::Asc);

        let placeholders: Vec<String> = (1..=rule_ids.len()).map(|i| format!("@P{i}")).collect();
        let mssql_cond_sql = format!(
            "SELECT j.short_url_redirect_rule_id, c.[type], c.match_key, c.match_value
             FROM redirect_conditions_in_short_url_redirect_rules j
             INNER JOIN redirect_conditions c ON c.id = j.redirect_condition_id
             WHERE j.short_url_redirect_rule_id IN ({})
             ORDER BY c.id ASC",
            placeholders.join(", ")
        );
        let mssql_cond_params: Vec<MssqlParam> =
            rule_ids.iter().copied().map(MssqlParam::I64).collect();

        let cond_rows =
            self.pool.select_all(&cond_stmt, &mssql_cond_sql, &mssql_cond_params).await?;

        let mut cond_map: HashMap<i64, Vec<RedirectCondition>> = HashMap::new();
        for row in cond_rows {
            let rule_id = row.get_i64("short_url_redirect_rule_id")?;
            let type_raw = row.get_string("type")?;
            let Some(condition_type) = RedirectConditionType::from_str_opt(&type_raw) else {
                continue;
            };
            cond_map.entry(rule_id).or_default().push(RedirectCondition {
                condition_type,
                match_key: row.get_opt_string("match_key")?,
                match_value: row.get_opt_string("match_value")?,
            });
        }

        let mut result = Vec::with_capacity(rules.len());
        for (rule_id, mut rule) in rules {
            if let Some(conds) = cond_map.remove(&rule_id) {
                rule.conditions = conds;
            }
            result.push(rule);
        }
        Ok(result)
    }

    #[allow(clippy::too_many_lines)]
    pub async fn set_rules(
        &self,
        short_url_id: i64,
        rules: &[SetShortUrlRedirectRule],
    ) -> DbResult<Vec<ShortUrlRedirectRule>> {
        let mut tx = self.pool.begin_tx().await?;

        tx.lock_link(Some(short_url_id)).await?;
        // 1. Collect old condition IDs linked to this short URL's rules
        let mut old_cond_stmt = Query::select();
        old_cond_stmt
            .column((Alias::new("j"), Alias::new("redirect_condition_id")))
            .from_as(Alias::new("redirect_conditions_in_short_url_redirect_rules"), Alias::new("j"))
            .join_as(
                JoinType::InnerJoin,
                Alias::new("short_url_redirect_rules"),
                Alias::new("r"),
                Expr::col((Alias::new("r"), Alias::new("id")))
                    .equals((Alias::new("j"), Alias::new("short_url_redirect_rule_id"))),
            )
            .and_where(Expr::col((Alias::new("r"), Alias::new("short_url_id"))).eq(short_url_id));

        let old_cond_rows = tx
            .select_all(
                &old_cond_stmt,
                "SELECT j.redirect_condition_id FROM redirect_conditions_in_short_url_redirect_rules j INNER JOIN short_url_redirect_rules r ON r.id = j.short_url_redirect_rule_id WHERE r.short_url_id = @P1",
                &[MssqlParam::I64(short_url_id)],
            )
            .await?;

        let mut old_cond_ids = Vec::with_capacity(old_cond_rows.len());
        for row in old_cond_rows {
            old_cond_ids.push(row.get_i64("redirect_condition_id")?);
        }

        // 2. Delete old rules (cascades join table)
        let mut del_rules = Query::delete();
        del_rules
            .from_table(Alias::new("short_url_redirect_rules"))
            .and_where(Expr::col(Alias::new("short_url_id")).eq(short_url_id));
        tx.delete(
            &del_rules,
            "DELETE FROM short_url_redirect_rules WHERE short_url_id = @P1",
            &[MssqlParam::I64(short_url_id)],
        )
        .await?;

        // 3. Delete orphaned old conditions
        if !old_cond_ids.is_empty() {
            let mut del_conds = Query::delete();
            del_conds
                .from_table(Alias::new("redirect_conditions"))
                .and_where(Expr::col(Alias::new("id")).is_in(old_cond_ids.iter().copied()));
            let placeholders: Vec<String> =
                (1..=old_cond_ids.len()).map(|i| format!("@P{i}")).collect();
            let mssql_del_conds = format!(
                "DELETE FROM redirect_conditions WHERE id IN ({})",
                placeholders.join(", ")
            );
            let mssql_params: Vec<MssqlParam> =
                old_cond_ids.iter().copied().map(MssqlParam::I64).collect();
            tx.delete(&del_conds, &mssql_del_conds, &mssql_params).await?;
        }

        let created = Self::insert_rules(&mut tx, short_url_id, rules).await?;
        tx.commit().await?;
        Ok(created)
    }

    pub(super) async fn insert_rules(
        tx: &mut super::common::DbTx<'_>,
        short_url_id: i64,
        rules: &[SetShortUrlRedirectRule],
    ) -> DbResult<Vec<ShortUrlRedirectRule>> {
        let mut created = Vec::with_capacity(rules.len());
        for (idx, rule) in rules.iter().enumerate() {
            let priority = i32::try_from(idx + 1).unwrap_or(i32::MAX);
            let mut ins_rule = Query::insert();
            ins_rule
                .into_table(Alias::new("short_url_redirect_rules"))
                .columns([
                    Alias::new("priority"),
                    Alias::new("long_url"),
                    Alias::new("short_url_id"),
                ])
                .values_panic([priority.into(), rule.long_url.clone().into(), short_url_id.into()]);

            let rule_id = tx
                .insert_returning_id(
                    &ins_rule,
                    "INSERT INTO short_url_redirect_rules (priority, long_url, short_url_id) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3)",
                    &[
                        MssqlParam::I32(priority),
                        MssqlParam::String(rule.long_url.clone()),
                        MssqlParam::I64(short_url_id),
                    ],
                )
                .await?;

            for cond in &rule.conditions {
                let mut ins_cond = Query::insert();
                ins_cond
                    .into_table(Alias::new("redirect_conditions"))
                    .columns([
                        Alias::new("type"),
                        Alias::new("match_key"),
                        Alias::new("match_value"),
                    ])
                    .values_panic([
                        cond.condition_type.as_str().into(),
                        cond.match_key.clone().into(),
                        cond.match_value.clone().into(),
                    ]);

                let cond_id = tx
                    .insert_returning_id(
                        &ins_cond,
                        "INSERT INTO redirect_conditions ([type], match_key, match_value) OUTPUT INSERTED.id VALUES (@P1, @P2, @P3)",
                        &[
                            MssqlParam::String(cond.condition_type.as_str().to_string()),
                            MssqlParam::OptString(cond.match_key.clone()),
                            MssqlParam::OptString(cond.match_value.clone()),
                        ],
                    )
                    .await?;

                let mut ins_join = Query::insert();
                ins_join
                    .into_table(Alias::new("redirect_conditions_in_short_url_redirect_rules"))
                    .columns([
                        Alias::new("short_url_redirect_rule_id"),
                        Alias::new("redirect_condition_id"),
                    ])
                    .values_panic([rule_id.into(), cond_id.into()]);
                tx.insert(
                    &ins_join,
                    "INSERT INTO redirect_conditions_in_short_url_redirect_rules (short_url_redirect_rule_id, redirect_condition_id) VALUES (@P1, @P2)",
                    &[MssqlParam::I64(rule_id), MssqlParam::I64(cond_id)],
                )
                .await?;
            }

            created.push(ShortUrlRedirectRule {
                priority,
                long_url: rule.long_url.clone(),
                conditions: rule.conditions.clone(),
            });
        }

        Ok(created)
    }
}
