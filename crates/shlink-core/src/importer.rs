use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::redirect_rule::RedirectConditionType;
use crate::serde_dates::{atom_date, opt_atom_date};
use crate::visit::{OrphanVisitType, VisitLocationDto};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportSource {
    Shlink,
    Csv,
    Bitly,
    Yourls,
}

impl ImportSource {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Shlink => "shlink",
            Self::Csv => "csv",
            Self::Bitly => "bitly",
            Self::Yourls => "yourls",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedShortUrlMeta {
    #[serde(with = "opt_atom_date", default)]
    pub valid_since: Option<DateTime<Utc>>,
    #[serde(with = "opt_atom_date", default)]
    pub valid_until: Option<DateTime<Utc>>,
    pub max_visits: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedRedirectCondition {
    #[serde(rename = "type")]
    pub condition_type: RedirectConditionType,
    pub match_key: Option<String>,
    pub match_value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedRedirectRule {
    pub long_url: String,
    pub conditions: Vec<ImportedRedirectCondition>,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedVisit {
    pub referer: String,
    pub user_agent: String,
    #[serde(with = "atom_date")]
    pub date: DateTime<Utc>,
    pub location: Option<VisitLocationDto>,
    #[serde(default)]
    pub potential_bot: Option<bool>,
    #[serde(default)]
    pub visited_url: Option<String>,
    #[serde(default)]
    pub redirect_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedOrphanVisit {
    pub referer: String,
    pub user_agent: String,
    #[serde(with = "atom_date")]
    pub date: DateTime<Utc>,
    pub location: Option<VisitLocationDto>,
    pub visited_url: Option<String>,
    #[serde(rename = "type")]
    pub orphan_type: OrphanVisitType,
    #[serde(default)]
    pub potential_bot: Option<bool>,
    #[serde(default)]
    pub redirect_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedDomainRedirects {
    pub domain: String,
    pub base_url_redirect: Option<String>,
    pub regular_404_redirect: Option<String>,
    pub invalid_short_url_redirect: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedShortUrl {
    pub source: ImportSource,
    pub long_url: String,
    pub short_code: String,
    #[serde(with = "atom_date")]
    pub created_at: DateTime<Utc>,
    pub domain: Option<String>,
    pub tags: Vec<String>,
    pub title: Option<String>,
    pub meta: ImportedShortUrlMeta,
    pub visits: Vec<ImportedVisit>,
    pub redirect_rules: Vec<ImportedRedirectRule>,
    #[serde(default)]
    pub crawlable: bool,
    #[serde(default = "default_true")]
    pub forward_query: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub shlink_urls: Vec<ImportedShortUrl>,
    pub orphan_visits: Vec<ImportedOrphanVisit>,
    #[serde(default)]
    pub domains: Vec<ImportedDomainRedirects>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportParams {
    pub import_short_codes: bool,
    pub import_visits: bool,
    pub import_orphan_visits: bool,
}

impl ImportedShortUrl {
    #[must_use]
    pub fn rules_for_update(&self) -> Vec<crate::SetShortUrlRedirectRule> {
        self.redirect_rules
            .iter()
            .map(|r| crate::SetShortUrlRedirectRule {
                long_url: r.long_url.clone(),
                conditions: r
                    .conditions
                    .iter()
                    .map(|c| crate::RedirectCondition {
                        condition_type: c.condition_type,
                        match_key: c.match_key.clone(),
                        match_value: c.match_value.clone(),
                    })
                    .collect(),
            })
            .collect()
    }
}
