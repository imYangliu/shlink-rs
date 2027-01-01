use std::io::Write;

use chrono::Utc;
use shlink_core::serde_dates::format_atom;
use shlink_core::{ApiKeyMeta, AppConfig, RoleDefinition, normalize_domain_authority};
use shlink_db::DatabasePool;

use crate::error::CliError;
use crate::io::{CliIo, parse_optional_date};

#[allow(clippy::too_many_arguments)]
pub async fn run_generate<W: Write>(
    pool: &DatabasePool,
    config: &AppConfig,
    io: &mut CliIo<'_, W>,
    name: Option<String>,
    expiration_date: Option<String>,
    author_only: bool,
    domain_only: Option<String>,
    no_orphan_visits: bool,
    key: Option<String>,
    key_hash: Option<String>,
) -> Result<(), CliError> {
    let parsed_exp =
        parse_optional_date(io.timezone, expiration_date.as_deref(), "--expiration-date")?;
    let mut roles = Vec::new();

    if author_only {
        roles.push(RoleDefinition::authored_short_urls());
    }
    if let Some(raw_dom) = domain_only {
        let auth = normalize_domain_authority(&raw_dom);
        if auth.is_empty() {
            return Err(CliError::InvalidInput("--domain-only cannot be empty".to_string()));
        }
        if !config.default_domain.is_empty() && auth == config.default_domain {
            return Err(CliError::InvalidInput(format!(
                "DOMAIN_SPECIFIC role cannot be assigned to default domain '{auth}'"
            )));
        }
        let dom = pool.domains().get_or_create(&auth).await?;
        roles.push(RoleDefinition::domain_specific(dom.id, dom.authority));
    }
    if no_orphan_visits {
        roles.push(RoleDefinition::no_orphan_visits());
    }

    let (meta, is_hashed_import) = if let Some(raw_hash) = key_hash {
        (ApiKeyMeta::from_hashed_key(&raw_hash, name, parsed_exp, roles)?, true)
    } else {
        let explicit_key = match key {
            Some(k) => {
                let trimmed = k.trim().to_string();
                if trimmed.is_empty() {
                    return Err(CliError::InvalidInput("--key cannot be empty".to_string()));
                }
                Some(trimmed)
            }
            None => None,
        };
        (ApiKeyMeta::from_params(explicit_key, name, parsed_exp, roles), false)
    };
    let created = pool.api_keys().create(&meta).await?;

    if is_hashed_import {
        writeln!(
            io.out,
            "Imported API key hash for \"{}\"",
            created.name.as_deref().unwrap_or("-")
        )?;
    } else {
        writeln!(io.out, "Generated API key: \"{}\"", meta.raw_key)?;
    }

    if !created.is_admin() {
        let rows = created
            .roles
            .iter()
            .map(|r| {
                let meta_str = serde_json::to_string(&r.meta).unwrap_or_else(|_| "{}".to_string());
                vec![r.role.as_str().to_string(), meta_str]
            })
            .collect();
        io.render_table(&["Role name", "Role metadata"], rows, Some("Roles"), None)?;
    }

    Ok(())
}

pub async fn run_initial<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    api_key: Option<String>,
) -> Result<(), CliError> {
    let raw_key = io.require_or_prompt(api_key, "Initial API key to create", "apiKey")?;
    match pool.api_keys().create_initial(&raw_key).await? {
        Some(_) => writeln!(io.out, "Initial API key created.")?,
        None => {
            writeln!(io.out, "Other API keys already exist. Initial API key creation skipped.")?;
        }
    }
    Ok(())
}

pub async fn run_list<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    enabled_only: bool,
) -> Result<(), CliError> {
    let keys = pool.api_keys().list(enabled_only).await?;
    let now = Utc::now();

    let mut headers = vec!["Name"];
    if !enabled_only {
        headers.push("Is enabled");
    }
    headers.push("Expiration date");
    headers.push("Roles");

    let rows = keys
        .into_iter()
        .map(|k| {
            let mut row = vec![k.name.clone().unwrap_or_else(|| "-".to_string())];
            if !enabled_only {
                let symbol = if k.is_valid(now) { "+++" } else { "---" };
                row.push(symbol.to_string());
            }
            let exp_str = k.expiration_date.as_ref().map_or_else(|| "-".to_string(), format_atom);
            row.push(exp_str);
            let roles_str = if k.is_admin() {
                "Admin".to_string()
            } else {
                k.roles
                    .iter()
                    .map(shlink_core::RoleDefinition::friendly_name)
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            row.push(roles_str);
            row
        })
        .collect();

    io.render_table(&headers, rows, None, None)
}

pub async fn run_disable<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    name: Option<String>,
) -> Result<(), CliError> {
    let resolved = if let Some(n) = name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        n
    } else {
        if !io.is_interactive() {
            return Err(CliError::InvalidInput("Missing required argument <name>".to_string()));
        }
        let keys = pool.api_keys().list(true).await?;
        let names: Vec<String> = keys.into_iter().filter_map(|k| k.name).collect();
        if names.is_empty() {
            return Err(CliError::Runtime("No enabled API keys available to disable".to_string()));
        }
        let idx = io.prompt_select("What API key do you want to disable?", &names)?;
        names[idx].clone()
    };

    pool.api_keys().disable_by_name(&resolved).await?;
    writeln!(io.out, "API key \"{resolved}\" properly disabled")?;
    Ok(())
}

pub async fn run_rename<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    old_name: Option<String>,
    new_name: Option<String>,
) -> Result<(), CliError> {
    let old = io.require_or_prompt(old_name, "What API key do you want to rename?", "oldName")?;
    let new = io.require_or_prompt(new_name, "What is the new name you want to set?", "newName")?;
    pool.api_keys().rename(&old, &new).await?;
    writeln!(io.out, "API key properly renamed")?;
    Ok(())
}

pub async fn run_delete<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    name: Option<String>,
    force: bool,
) -> Result<(), CliError> {
    let resolved = if let Some(n) = name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        n
    } else {
        if !io.is_interactive() {
            return Err(CliError::InvalidInput("Missing required argument <name>".to_string()));
        }
        let keys = pool.api_keys().list(false).await?;
        let names: Vec<String> = keys.into_iter().filter_map(|k| k.name).collect();
        if names.is_empty() {
            return Err(CliError::Runtime("No API keys available to delete".to_string()));
        }
        let idx = io.prompt_select("What API key do you want to delete?", &names)?;
        names[idx].clone()
    };

    if !force && io.is_interactive() {
        let confirmed = io.prompt_confirm(
            "You are about to delete an API key. This action cannot be undone. Are you sure?",
            false,
        )?;
        if !confirmed {
            return Err(CliError::Runtime("API key deletion aborted".to_string()));
        }
    }

    pool.api_keys().delete_by_name(&resolved).await?;
    writeln!(io.out, "API key \"{resolved}\" properly deleted")?;
    Ok(())
}
