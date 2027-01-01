use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::crypto::hash_api_key;
use crate::serde_dates::opt_atom_date;

/// API key role names matching Shlink's `Role` enum (`api_key_roles.role_name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Role {
    #[serde(rename = "AUTHORED_SHORT_URLS")]
    AuthoredShortUrls,
    #[serde(rename = "DOMAIN_SPECIFIC")]
    DomainSpecific,
    #[serde(rename = "NO_ORPHAN_VISITS")]
    NoOrphanVisits,
}

impl Role {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AuthoredShortUrls => "AUTHORED_SHORT_URLS",
            Self::DomainSpecific => "DOMAIN_SPECIFIC",
            Self::NoOrphanVisits => "NO_ORPHAN_VISITS",
        }
    }

    #[must_use]
    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value {
            "AUTHORED_SHORT_URLS" => Some(Self::AuthoredShortUrls),
            "DOMAIN_SPECIFIC" => Some(Self::DomainSpecific),
            "NO_ORPHAN_VISITS" => Some(Self::NoOrphanVisits),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleDefinition {
    pub role: Role,
    pub meta: Value,
}

impl RoleDefinition {
    #[must_use]
    pub fn authored_short_urls() -> Self {
        Self { role: Role::AuthoredShortUrls, meta: serde_json::json!({}) }
    }

    #[must_use]
    pub fn domain_specific(domain_id: i64, authority: impl Into<String>) -> Self {
        Self {
            role: Role::DomainSpecific,
            meta: serde_json::json!({
                "domain_id": domain_id.to_string(),
                "authority": authority.into(),
            }),
        }
    }

    #[must_use]
    pub fn no_orphan_visits() -> Self {
        Self { role: Role::NoOrphanVisits, meta: serde_json::json!({}) }
    }

    #[must_use]
    pub fn domain_id(&self) -> Option<i64> {
        let val = self.meta.get("domain_id")?;
        if let Some(s) = val.as_str() { s.parse::<i64>().ok() } else { val.as_i64() }
    }

    #[must_use]
    pub fn domain_authority(&self) -> Option<&str> {
        self.meta.get("authority").and_then(Value::as_str)
    }

    #[must_use]
    pub fn friendly_name(&self) -> String {
        match self.role {
            Role::AuthoredShortUrls => "Author only".to_string(),
            Role::DomainSpecific => {
                format!("Domain only: {}", self.domain_authority().unwrap_or(""))
            }
            Role::NoOrphanVisits => "No orphan visits".to_string(),
        }
    }
}

/// Persisted API key entity (`api_keys` + `api_key_roles`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKey {
    pub id: i64,
    pub key: String,
    pub name: Option<String>,
    #[serde(with = "opt_atom_date")]
    pub expiration_date: Option<DateTime<Utc>>,
    pub enabled: bool,
    pub roles: Vec<RoleDefinition>,
}

impl ApiKey {
    #[must_use]
    pub fn is_valid(&self, now: DateTime<Utc>) -> bool {
        if !self.enabled {
            return false;
        }
        match self.expiration_date {
            Some(exp) => exp > now,
            None => true,
        }
    }

    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.roles.is_empty()
    }

    #[must_use]
    pub fn has_role(&self, role: Role) -> bool {
        self.roles.iter().any(|r| r.role == role)
    }

    #[must_use]
    pub fn is_authored_only(&self) -> bool {
        self.has_role(Role::AuthoredShortUrls)
    }

    #[must_use]
    pub fn forbids_orphan_visits(&self) -> bool {
        self.has_role(Role::NoOrphanVisits)
    }

    #[must_use]
    pub fn domain_role_scope(&self) -> Option<(Option<i64>, Option<&str>)> {
        self.roles
            .iter()
            .find(|r| r.role == Role::DomainSpecific)
            .map(|r| (r.domain_id(), r.domain_authority()))
    }

    #[must_use]
    pub fn can_manage_tags(&self) -> bool {
        !self.is_authored_only() && self.domain_role_scope().is_none()
    }
}

/// Metadata used when generating/creating a new API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyMeta {
    pub raw_key: String,
    pub hashed_key: String,
    pub name: String,
    pub expiration_date: Option<DateTime<Utc>>,
    pub roles: Vec<RoleDefinition>,
}

impl ApiKeyMeta {
    #[must_use]
    pub fn from_params(
        raw_key: Option<String>,
        name: Option<String>,
        expiration_date: Option<DateTime<Utc>>,
        roles: Vec<RoleDefinition>,
    ) -> Self {
        let key_was_generated = raw_key.is_none();
        let resolved_key = raw_key.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let resolved_name = match name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
            Some(n) if n != resolved_key => n,
            _ => {
                if key_was_generated {
                    let prefix: String = resolved_key.chars().take(8).collect();
                    format!("{prefix}-****-****-****-************")
                } else {
                    format!("key-{}", uuid::Uuid::new_v4())
                }
            }
        };
        let hashed_key = hash_api_key(&resolved_key);
        Self { raw_key: resolved_key, hashed_key, name: resolved_name, expiration_date, roles }
    }

    /// Build `ApiKeyMeta` from a pre-computed 64-char SHA-256 hex digest (for importing existing keys).
    pub fn from_hashed_key(
        hashed_key: &str,
        name: Option<String>,
        expiration_date: Option<DateTime<Utc>>,
        roles: Vec<RoleDefinition>,
    ) -> Result<Self, crate::error::CoreError> {
        let normalized = hashed_key.trim().to_ascii_lowercase();
        if normalized.len() != 64 || !normalized.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(crate::error::CoreError::InvalidArgument(
                "key-hash must be a 64-character hex SHA-256 digest".to_string(),
            ));
        }
        let resolved_name = match name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
            Some(n) if n != normalized && hash_api_key(&n) != normalized => n,
            _ => format!("imported-{}", &normalized[..12]),
        };
        Ok(Self {
            raw_key: String::new(),
            hashed_key: normalized,
            name: resolved_name,
            expiration_date,
            roles,
        })
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    #[test]
    fn validates_enabled_and_expiration() {
        let now = Utc::now();
        let valid = ApiKey {
            id: 1,
            key: hash_api_key("secret"),
            name: Some("test".to_string()),
            expiration_date: Some(now + Duration::hours(1)),
            enabled: true,
            roles: Vec::new(),
        };
        assert!(valid.is_valid(now));
        assert!(valid.is_admin());
        assert!(valid.can_manage_tags());

        let expired = ApiKey { expiration_date: Some(now - Duration::seconds(1)), ..valid.clone() };
        assert!(!expired.is_valid(now));

        let disabled = ApiKey { enabled: false, ..valid };
        assert!(!disabled.is_valid(now));
    }

    #[test]
    fn role_helpers_work() {
        let key = ApiKey {
            id: 2,
            key: "abc".to_string(),
            name: Some("dom".to_string()),
            expiration_date: None,
            enabled: true,
            roles: vec![
                RoleDefinition::domain_specific(42, "s.test"),
                RoleDefinition::no_orphan_visits(),
            ],
        };
        assert!(!key.is_admin());
        assert!(!key.can_manage_tags());
        assert!(key.forbids_orphan_visits());
        assert_eq!(key.domain_role_scope(), Some((Some(42), Some("s.test"))));
    }
}
