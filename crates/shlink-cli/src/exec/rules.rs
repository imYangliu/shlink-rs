use std::io::Write;

use shlink_core::{
    Browser, CoreError, DeviceType, RedirectCondition, RedirectConditionType,
    SetShortUrlRedirectRule, ShortUrlIdentifier, ShortUrlRedirectRule, validate_long_url,
};
use shlink_db::DatabasePool;

use crate::error::CliError;
use crate::io::{CliIo, parse_optional_date};

pub async fn run_manage_rules<W: Write>(
    pool: &DatabasePool,
    io: &mut CliIo<'_, W>,
    short_code: Option<String>,
    domain: Option<String>,
    rules_json: Option<String>,
    clear: bool,
) -> Result<(), CliError> {
    let code = io.require_or_prompt(
        short_code,
        "Which short code's redirect rules do you want to manage?",
        "shortCode",
    )?;
    let identifier = ShortUrlIdentifier::new(code.clone(), domain.clone());
    let short_url = pool
        .short_urls()
        .find_one(&identifier, None)
        .await?
        .ok_or(CoreError::ShortUrlNotFound { short_code: code, domain })?;

    if clear {
        pool.redirect_rules().set_rules(short_url.id, &[]).await?;
        writeln!(io.out, "Rules properly saved")?;
        return Ok(());
    }

    if let Some(raw_json) = rules_json {
        let parsed: Vec<SetShortUrlRedirectRule> = serde_json::from_str(&raw_json)
            .map_err(|e| CliError::InvalidInput(format!("Invalid --rules JSON: {e}")))?;
        validate_rules(&parsed, io.timezone)?;
        let saved = pool.redirect_rules().set_rules(short_url.id, &parsed).await?;
        render_rules_table(io, &saved)?;
        writeln!(io.out, "Rules properly saved")?;
        return Ok(());
    }

    let current = pool.redirect_rules().list_rules(short_url.id).await?;
    if !io.is_interactive() {
        render_rules_table(io, &current)?;
        return Ok(());
    }

    let Some(updated) = interactive_manage_rules(io, current)? else {
        writeln!(io.out, "Changes discarded.")?;
        return Ok(());
    };
    let set_rules: Vec<SetShortUrlRedirectRule> = updated
        .into_iter()
        .map(|r| SetShortUrlRedirectRule { long_url: r.long_url, conditions: r.conditions })
        .collect();
    validate_rules(&set_rules, io.timezone)?;
    pool.redirect_rules().set_rules(short_url.id, &set_rules).await?;
    writeln!(io.out, "Rules properly saved")?;
    Ok(())
}

fn validate_rules(
    rules: &[SetShortUrlRedirectRule],
    timezone: shlink_core::serde_dates::Tz,
) -> Result<(), CliError> {
    for (idx, rule) in rules.iter().enumerate() {
        validate_long_url(&rule.long_url).map_err(|e| {
            CliError::InvalidInput(format!("Rule #{} has invalid longUrl: {e}", idx + 1))
        })?;
        if rule.conditions.is_empty() {
            return Err(CliError::InvalidInput(format!(
                "Rule #{} must contain at least one condition",
                idx + 1
            )));
        }
        for cond in &rule.conditions {
            if matches!(
                cond.condition_type,
                RedirectConditionType::QueryParam
                    | RedirectConditionType::AnyValueQueryParam
                    | RedirectConditionType::ValuelessQueryParam
            ) && cond.match_key.as_deref().is_none_or(|k| k.trim().is_empty())
            {
                return Err(CliError::InvalidInput(format!(
                    "Rule #{} condition '{}' requires non-empty matchKey",
                    idx + 1,
                    cond.condition_type.as_str()
                )));
            }
            let val = cond.match_value.as_deref().unwrap_or("");
            if !cond.condition_type.is_valid_in_zone(val, timezone) {
                return Err(CliError::InvalidInput(format!(
                    "Rule #{} has invalid matchValue '{val}' for condition type '{}'",
                    idx + 1,
                    cond.condition_type.as_str()
                )));
            }
        }
    }
    Ok(())
}

fn render_rules_table<W: Write>(
    io: &mut CliIo<'_, W>,
    rules: &[ShortUrlRedirectRule],
) -> Result<(), CliError> {
    if rules.is_empty() {
        writeln!(io.out, "// No rules found.")?;
        return Ok(());
    }
    let width = rules.len().to_string().len();
    let rows = rules
        .iter()
        .enumerate()
        .map(|(i, rule)| {
            let conds = rule
                .conditions
                .iter()
                .map(RedirectCondition::to_human_friendly)
                .collect::<Vec<_>>()
                .join(" AND ");
            vec![format!("{:0>width$}", i + 1, width = width), conds, rule.long_url.clone()]
        })
        .collect();
    io.render_table(&["Priority", "Conditions", "Redirect to"], rows, None, None)
}

fn interactive_manage_rules<W: Write>(
    io: &mut CliIo<'_, W>,
    mut rules: Vec<ShortUrlRedirectRule>,
) -> Result<Option<Vec<ShortUrlRedirectRule>>, CliError> {
    let actions = vec![
        "Add rule".to_string(),
        "Remove rule".to_string(),
        "Re-arrange rule".to_string(),
        "Save and exit".to_string(),
        "Discard changes".to_string(),
    ];

    loop {
        render_rules_table(io, &rules)?;
        let choice = io.prompt_select("What do you want to do next?", &actions)?;
        match choice {
            0 => {
                let new_rule = prompt_new_rule(io, rules.len() + 1)?;
                let idx =
                    usize::try_from((new_rule.priority - 1).max(0)).unwrap_or(0).min(rules.len());
                rules.insert(idx, new_rule);
                resequence_priorities(&mut rules);
            }
            1 => {
                if rules.is_empty() {
                    writeln!(io.out, "There are no rules to remove.")?;
                    continue;
                }
                let items: Vec<String> = rules
                    .iter()
                    .enumerate()
                    .map(|(i, r)| format!("{} - {}", i + 1, r.long_url))
                    .collect();
                let idx = io.prompt_select("What rule do you want to delete?", &items)?;
                rules.remove(idx);
                resequence_priorities(&mut rules);
            }
            2 => {
                if rules.is_empty() {
                    writeln!(io.out, "There are no rules to re-arrange.")?;
                    continue;
                }
                let items: Vec<String> = rules
                    .iter()
                    .enumerate()
                    .map(|(i, r)| format!("{} - {}", i + 1, r.long_url))
                    .collect();
                let old_idx = io.prompt_select("What rule do you want to re-arrange?", &items)?;
                let prio_str = io.require_or_prompt(
                    None,
                    &format!("New priority (1..={})", rules.len()),
                    "priority",
                )?;
                let new_prio: usize = prio_str
                    .parse::<usize>()
                    .map_err(|_| CliError::InvalidInput("Priority must be a number".to_string()))?;
                let new_idx = new_prio.saturating_sub(1).min(rules.len() - 1);
                let rule = rules.remove(old_idx);
                rules.insert(new_idx, rule);
                resequence_priorities(&mut rules);
            }
            3 => return Ok(Some(rules)),
            _ => return Ok(None),
        }
    }
}

fn resequence_priorities(rules: &mut [ShortUrlRedirectRule]) {
    for (idx, r) in rules.iter_mut().enumerate() {
        r.priority = i32::try_from(idx + 1).unwrap_or(i32::MAX);
    }
}

#[allow(clippy::too_many_lines)]
fn prompt_new_rule<W: Write>(
    io: &CliIo<'_, W>,
    max_priority: usize,
) -> Result<ShortUrlRedirectRule, CliError> {
    let prio_raw = io.prompt_optional_str(&format!(
        "Rule priority (1..={max_priority}, default {max_priority})"
    ))?;
    let priority = match prio_raw {
        Some(raw) => raw
            .parse::<i32>()
            .map_err(|_| CliError::InvalidInput("Priority must be a number".to_string()))?
            .clamp(1, i32::try_from(max_priority).unwrap_or(i32::MAX)),
        None => i32::try_from(max_priority).unwrap_or(i32::MAX),
    };

    let long_url =
        io.require_or_prompt(None, "Long URL to redirect when the rule matches", "longUrl")?;
    validate_long_url(&long_url).map_err(CliError::InvalidInput)?;

    let cond_types = [
        RedirectConditionType::Device,
        RedirectConditionType::Browser,
        RedirectConditionType::Language,
        RedirectConditionType::QueryParam,
        RedirectConditionType::AnyValueQueryParam,
        RedirectConditionType::ValuelessQueryParam,
        RedirectConditionType::IpAddress,
        RedirectConditionType::GeolocationCountryCode,
        RedirectConditionType::GeolocationCityName,
        RedirectConditionType::BeforeDate,
        RedirectConditionType::AfterDate,
    ];
    let cond_labels: Vec<String> = cond_types.iter().map(|t| t.as_str().to_string()).collect();

    let mut conditions = Vec::new();
    loop {
        let idx = io.prompt_select("Type of the condition?", &cond_labels)?;
        let ctype = cond_types[idx];
        let cond = match ctype {
            RedirectConditionType::Device => {
                let devices: Vec<String> = [
                    DeviceType::Android,
                    DeviceType::Ios,
                    DeviceType::Mobile,
                    DeviceType::Windows,
                    DeviceType::Macos,
                    DeviceType::Linux,
                    DeviceType::Chromeos,
                    DeviceType::Desktop,
                ]
                .iter()
                .map(|d| d.as_str().to_string())
                .collect();
                let d_idx = io.prompt_select("Device to match?", &devices)?;
                RedirectCondition {
                    condition_type: ctype,
                    match_key: None,
                    match_value: Some(devices[d_idx].clone()),
                }
            }
            RedirectConditionType::Browser => {
                let browsers: Vec<String> = [
                    Browser::Chrome,
                    Browser::Firefox,
                    Browser::Edge,
                    Browser::Safari,
                    Browser::Opera,
                    Browser::AndroidBrowser,
                ]
                .iter()
                .map(|b| b.as_str().to_string())
                .collect();
                let b_idx = io.prompt_select("Browser to match?", &browsers)?;
                RedirectCondition {
                    condition_type: ctype,
                    match_key: None,
                    match_value: Some(browsers[b_idx].clone()),
                }
            }
            RedirectConditionType::QueryParam => {
                let key = io.require_or_prompt(None, "Query param name?", "matchKey")?;
                let val = io.prompt_optional_str("Query param value?")?.unwrap_or_default();
                RedirectCondition {
                    condition_type: ctype,
                    match_key: Some(key),
                    match_value: Some(val),
                }
            }
            RedirectConditionType::AnyValueQueryParam
            | RedirectConditionType::ValuelessQueryParam => {
                let key = io.require_or_prompt(None, "Query param name?", "matchKey")?;
                RedirectCondition { condition_type: ctype, match_key: Some(key), match_value: None }
            }
            RedirectConditionType::BeforeDate | RedirectConditionType::AfterDate => {
                let raw = io.require_or_prompt(None, "Date to match (ISO-8601)?", "matchValue")?;
                let dt = parse_optional_date(io.timezone, Some(&raw), "date")?
                    .ok_or_else(|| CliError::InvalidInput("Invalid date".to_string()))?;
                RedirectCondition {
                    condition_type: ctype,
                    match_key: None,
                    match_value: Some(dt.to_rfc3339()),
                }
            }
            _ => {
                let val = io.require_or_prompt(None, "Match value?", "matchValue")?;
                RedirectCondition { condition_type: ctype, match_key: None, match_value: Some(val) }
            }
        };
        conditions.push(cond);

        if !io.prompt_confirm("Do you want to add another condition?", false)? {
            break;
        }
    }

    Ok(ShortUrlRedirectRule { priority, long_url, conditions })
}
