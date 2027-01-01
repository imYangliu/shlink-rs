use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ip::{ip_matches_pattern, is_static_ip_cidr_or_wildcard};
#[cfg(test)]
use crate::serde_dates::parse_iso_datetime;
use crate::user_agent::{Browser, DeviceType, match_language};
use crate::visit::VisitLocationDto;

/// ISO 3166-1 alpha-2 two-letter country codes matching Shlink's `ISO_COUNTRY_CODES`.
pub const ISO_COUNTRY_CODES: &[&str] = &[
    "AF", "AX", "AL", "DZ", "AS", "AD", "AO", "AI", "AQ", "AG", "AR", "AM", "AW", "AU", "AT", "AZ",
    "BS", "BH", "BD", "BB", "BY", "BE", "BZ", "BJ", "BM", "BT", "BO", "BQ", "BA", "BW", "BV", "BR",
    "IO", "BN", "BG", "BF", "BI", "CV", "KH", "CM", "CA", "KY", "CF", "TD", "CL", "CN", "CX", "CC",
    "CO", "KM", "CG", "CD", "CK", "CR", "CI", "HR", "CU", "CW", "CY", "CZ", "DK", "DJ", "DM", "DO",
    "EC", "EG", "SV", "GQ", "ER", "EE", "SZ", "ET", "FK", "FO", "FJ", "FI", "FR", "GF", "PF", "TF",
    "GA", "GM", "GE", "DE", "GH", "GI", "GR", "GL", "GD", "GP", "GU", "GT", "GG", "GN", "GW", "GY",
    "HT", "HM", "VA", "HN", "HK", "HU", "IS", "IN", "ID", "IR", "IQ", "IE", "IM", "IL", "IT", "JM",
    "JP", "JE", "JO", "KZ", "KE", "KI", "KP", "KR", "KW", "KG", "LA", "LV", "LB", "LS", "LR", "LY",
    "LI", "LT", "LU", "MO", "MG", "MW", "MY", "MV", "ML", "MT", "MH", "MQ", "MR", "MU", "YT", "MX",
    "FM", "MD", "MC", "MN", "ME", "MS", "MA", "MZ", "MM", "NA", "NR", "NP", "NL", "NC", "NZ", "NI",
    "NE", "NG", "NU", "NF", "MK", "MP", "NO", "OM", "PK", "PW", "PS", "PA", "PG", "PY", "PE", "PH",
    "PN", "PL", "PT", "PR", "QA", "RE", "RO", "RU", "RW", "BL", "SH", "KN", "LC", "MF", "PM", "VC",
    "WS", "SM", "ST", "SA", "SN", "RS", "SC", "SL", "SG", "SX", "SK", "SI", "SB", "SO", "ZA", "GS",
    "SS", "ES", "LK", "SD", "SR", "SJ", "SE", "CH", "SY", "TW", "TJ", "TZ", "TH", "TL", "TG", "TK",
    "TO", "TT", "TN", "TR", "TM", "TC", "TV", "UG", "UA", "AE", "GB", "US", "UM", "UY", "UZ", "VU",
    "VE", "VN", "VG", "VI", "WF", "EH", "YE", "ZM", "ZW",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RedirectConditionType {
    Device,
    Language,
    QueryParam,
    AnyValueQueryParam,
    ValuelessQueryParam,
    IpAddress,
    GeolocationCountryCode,
    GeolocationCityName,
    BeforeDate,
    AfterDate,
    Browser,
}

impl RedirectConditionType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::Language => "language",
            Self::QueryParam => "query-param",
            Self::AnyValueQueryParam => "any-value-query-param",
            Self::ValuelessQueryParam => "valueless-query-param",
            Self::IpAddress => "ip-address",
            Self::GeolocationCountryCode => "geolocation-country-code",
            Self::GeolocationCityName => "geolocation-city-name",
            Self::BeforeDate => "before-date",
            Self::AfterDate => "after-date",
            Self::Browser => "browser",
        }
    }

    #[must_use]
    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw {
            "device" => Some(Self::Device),
            "language" => Some(Self::Language),
            "query-param" => Some(Self::QueryParam),
            "any-value-query-param" => Some(Self::AnyValueQueryParam),
            "valueless-query-param" => Some(Self::ValuelessQueryParam),
            "ip-address" => Some(Self::IpAddress),
            "geolocation-country-code" => Some(Self::GeolocationCountryCode),
            "geolocation-city-name" => Some(Self::GeolocationCityName),
            "before-date" => Some(Self::BeforeDate),
            "after-date" => Some(Self::AfterDate),
            "browser" => Some(Self::Browser),
            _ => None,
        }
    }

    /// Validate a condition's `matchValue` against the condition type rules.
    #[must_use]
    pub fn is_valid_value(self, value: &str) -> bool {
        self.is_valid_in_zone(value, chrono_tz::UTC)
    }

    #[must_use]
    pub fn is_valid_in_zone(self, value: &str, timezone: chrono_tz::Tz) -> bool {
        match self {
            Self::Device => DeviceType::from_str_opt(value).is_some(),
            Self::Browser => Browser::from_str_opt(value).is_some(),
            Self::IpAddress => is_static_ip_cidr_or_wildcard(value),
            Self::GeolocationCountryCode => ISO_COUNTRY_CODES.contains(&value),
            Self::QueryParam => !value.is_empty(),
            Self::BeforeDate | Self::AfterDate => {
                crate::serde_dates::parse_in_timezone(value, timezone).is_some()
            }
            Self::Language
            | Self::AnyValueQueryParam
            | Self::ValuelessQueryParam
            | Self::GeolocationCityName => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedirectCondition {
    #[serde(rename = "type")]
    pub condition_type: RedirectConditionType,
    pub match_key: Option<String>,
    pub match_value: Option<String>,
}

impl RedirectCondition {
    #[must_use]
    pub fn matches(&self, ctx: &RedirectContext<'_>) -> bool {
        match self.condition_type {
            RedirectConditionType::QueryParam => {
                let Some(key) = self.match_key.as_deref() else {
                    return false;
                };
                let Some(expected) = self.match_value.as_deref() else {
                    return false;
                };
                ctx.query_params.get(key).and_then(|v| v.as_deref()).is_some_and(|v| v == expected)
            }
            RedirectConditionType::AnyValueQueryParam => {
                let Some(key) = self.match_key.as_deref() else {
                    return false;
                };
                ctx.query_params.contains_key(key)
            }
            RedirectConditionType::ValuelessQueryParam => {
                let Some(key) = self.match_key.as_deref() else {
                    return false;
                };
                match ctx.query_params.get(key) {
                    Some(None) => true,
                    Some(Some(val)) => val.is_empty(),
                    None => false,
                }
            }
            RedirectConditionType::Language => {
                let Some(target) = self.match_value.as_deref() else {
                    return false;
                };
                ctx.accept_language.is_some_and(|header| match_language(header, target))
            }
            RedirectConditionType::Device => {
                let Some(expected) = self.match_value.as_deref().and_then(DeviceType::from_str_opt)
                else {
                    return false;
                };
                ctx.user_agent
                    .is_some_and(|ua| DeviceType::match_from_user_agent(ua).contains(&expected))
            }
            RedirectConditionType::Browser => {
                let Some(expected) = self.match_value.as_deref().and_then(Browser::from_str_opt)
                else {
                    return false;
                };
                ctx.user_agent
                    .and_then(Browser::match_from_user_agent)
                    .is_some_and(|b| b == expected)
            }
            RedirectConditionType::IpAddress => {
                let Some(pattern) = self.match_value.as_deref() else {
                    return false;
                };
                ctx.remote_ip.is_some_and(|ip| ip_matches_pattern(ip, pattern))
            }
            RedirectConditionType::GeolocationCountryCode => {
                let Some(expected) = self.match_value.as_deref() else {
                    return false;
                };
                ctx.geolocation.is_some_and(|loc| loc.country_code.eq_ignore_ascii_case(expected))
            }
            RedirectConditionType::GeolocationCityName => {
                let Some(expected) = self.match_value.as_deref() else {
                    return false;
                };
                ctx.geolocation.is_some_and(|loc| loc.city_name.eq_ignore_ascii_case(expected))
            }
            RedirectConditionType::BeforeDate => {
                let Some(date) = self
                    .match_value
                    .as_deref()
                    .and_then(|v| crate::serde_dates::parse_in_timezone(v, ctx.timezone))
                else {
                    return false;
                };
                ctx.now < date
            }
            RedirectConditionType::AfterDate => {
                let Some(date) = self
                    .match_value
                    .as_deref()
                    .and_then(|v| crate::serde_dates::parse_in_timezone(v, ctx.timezone))
                else {
                    return false;
                };
                ctx.now > date
            }
        }
    }

    #[must_use]
    pub fn to_human_friendly(&self) -> String {
        let val = self.match_value.as_deref().unwrap_or("");
        let key = self.match_key.as_deref().unwrap_or("");
        match self.condition_type {
            RedirectConditionType::Device => format!("device is {val}"),
            RedirectConditionType::Language => format!("{val} language is accepted"),
            RedirectConditionType::QueryParam => format!("query string contains {key}={val}"),
            RedirectConditionType::AnyValueQueryParam => {
                format!("query string contains {key} param")
            }
            RedirectConditionType::ValuelessQueryParam => {
                format!("query string contains {key} param without a value")
            }
            RedirectConditionType::IpAddress => format!("IP address matches {val}"),
            RedirectConditionType::GeolocationCountryCode => format!("country code is {val}"),
            RedirectConditionType::GeolocationCityName => format!("city name is {val}"),
            RedirectConditionType::BeforeDate => format!("date is before {val}"),
            RedirectConditionType::AfterDate => format!("date is after {val}"),
            RedirectConditionType::Browser => format!("browser is {val}"),
        }
    }
}

/// Conditional redirect rule (`ShortUrlRedirectRule.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortUrlRedirectRule {
    pub priority: i32,
    pub long_url: String,
    pub conditions: Vec<RedirectCondition>,
}

impl ShortUrlRedirectRule {
    /// A rule matches when it has at least one condition and ALL conditions match (logical AND).
    #[must_use]
    pub fn matches(&self, ctx: &RedirectContext<'_>) -> bool {
        !self.conditions.is_empty() && self.conditions.iter().all(|c| c.matches(ctx))
    }
}

/// Input payload item for `POST /rest/v{v}/short-urls/{shortCode}/redirect-rules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetShortUrlRedirectRule {
    pub long_url: String,
    pub conditions: Vec<RedirectCondition>,
}

/// Request attributes used to evaluate redirect rules.
#[derive(Debug, Clone)]
pub struct RedirectContext<'a> {
    pub user_agent: Option<&'a str>,
    pub accept_language: Option<&'a str>,
    pub query_params: BTreeMap<String, Option<String>>,
    pub remote_ip: Option<&'a str>,
    pub geolocation: Option<&'a VisitLocationDto>,
    pub now: DateTime<Utc>,
    pub timezone: chrono_tz::Tz,
}

impl Default for RedirectContext<'_> {
    fn default() -> Self {
        Self {
            user_agent: None,
            accept_language: None,
            query_params: BTreeMap::new(),
            remote_ip: None,
            geolocation: None,
            now: Utc::now(),
            timezone: chrono_tz::UTC,
        }
    }
}

/// Evaluates ordered redirect rules (`priority ASC`) and resolves the winning destination URL.
pub struct RedirectRuleMatcher;

impl RedirectRuleMatcher {
    #[must_use]
    pub fn resolve_long_url<'a>(
        default_long_url: &'a str,
        rules: &'a [ShortUrlRedirectRule],
        ctx: &RedirectContext<'_>,
    ) -> &'a str {
        let mut sorted: Vec<&ShortUrlRedirectRule> = rules.iter().collect();
        sorted.sort_by_key(|r| r.priority);

        for rule in sorted {
            if rule.matches(ctx) {
                return &rule.long_url;
            }
        }

        default_long_url
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    fn cond(
        condition_type: RedirectConditionType,
        match_key: Option<&str>,
        match_value: Option<&str>,
    ) -> RedirectCondition {
        RedirectCondition {
            condition_type,
            match_key: match_key.map(str::to_string),
            match_value: match_value.map(str::to_string),
        }
    }

    #[test]
    fn naive_rule_dates_follow_server_zone() {
        let ctx = RedirectContext {
            timezone: chrono_tz::Asia::Shanghai,
            now: parse_iso_datetime("2026-12-31T17:00:00Z").unwrap(),
            ..Default::default()
        };
        assert!(cond(RedirectConditionType::AfterDate, None, Some("2027-01-01")).matches(&ctx));
        assert!(!cond(RedirectConditionType::BeforeDate, None, Some("2027-01-01")).matches(&ctx));
        assert!(
            cond(RedirectConditionType::BeforeDate, None, Some("2027-01-01T00:00:00Z"))
                .matches(&ctx)
        );
    }

    #[test]
    fn evaluates_all_11_condition_types() {
        let now = Utc::now();
        let loc = VisitLocationDto::new(
            "Madrid".to_string(),
            "ES".to_string(),
            "Spain".to_string(),
            40.4,
            -3.7,
            "Madrid".to_string(),
            "Europe/Madrid".to_string(),
        );
        let mut query = BTreeMap::new();
        query.insert("foo".to_string(), Some("bar".to_string()));
        query.insert("flag".to_string(), None);
        query.insert("empty".to_string(), Some(String::new()));

        let ctx = RedirectContext {
            user_agent: Some(
                "Mozilla/5.0 (Linux; Android 13) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/109.0.5414.86 Mobile Safari/537.36",
            ),
            accept_language: Some("en-US,es-ES;q=0.9"),
            query_params: query,
            remote_ip: Some("192.168.1.35"),
            geolocation: Some(&loc),
            now,
            timezone: chrono_tz::UTC,
        };

        assert!(cond(RedirectConditionType::Device, None, Some("android")).matches(&ctx));
        assert!(cond(RedirectConditionType::Device, None, Some("mobile")).matches(&ctx));
        assert!(!cond(RedirectConditionType::Device, None, Some("ios")).matches(&ctx));

        assert!(cond(RedirectConditionType::Browser, None, Some("chrome")).matches(&ctx));
        assert!(!cond(RedirectConditionType::Browser, None, Some("firefox")).matches(&ctx));

        assert!(cond(RedirectConditionType::Language, None, Some("es-ES")).matches(&ctx));
        assert!(cond(RedirectConditionType::Language, None, Some("en")).matches(&ctx));
        assert!(!cond(RedirectConditionType::Language, None, Some("fr")).matches(&ctx));

        assert!(cond(RedirectConditionType::QueryParam, Some("foo"), Some("bar")).matches(&ctx));
        assert!(!cond(RedirectConditionType::QueryParam, Some("foo"), Some("baz")).matches(&ctx));

        assert!(cond(RedirectConditionType::AnyValueQueryParam, Some("foo"), None).matches(&ctx));
        assert!(cond(RedirectConditionType::AnyValueQueryParam, Some("flag"), None).matches(&ctx));
        assert!(
            !cond(RedirectConditionType::AnyValueQueryParam, Some("missing"), None).matches(&ctx)
        );

        assert!(cond(RedirectConditionType::ValuelessQueryParam, Some("flag"), None).matches(&ctx));
        assert!(
            cond(RedirectConditionType::ValuelessQueryParam, Some("empty"), None).matches(&ctx)
        );
        assert!(!cond(RedirectConditionType::ValuelessQueryParam, Some("foo"), None).matches(&ctx));

        assert!(cond(RedirectConditionType::IpAddress, None, Some("192.168.1.0/24")).matches(&ctx));
        assert!(cond(RedirectConditionType::IpAddress, None, Some("192.*.1.*")).matches(&ctx));
        assert!(!cond(RedirectConditionType::IpAddress, None, Some("10.0.0.0/8")).matches(&ctx));

        assert!(
            cond(RedirectConditionType::GeolocationCountryCode, None, Some("es")).matches(&ctx)
        );
        assert!(
            !cond(RedirectConditionType::GeolocationCountryCode, None, Some("US")).matches(&ctx)
        );

        assert!(
            cond(RedirectConditionType::GeolocationCityName, None, Some("madrid")).matches(&ctx)
        );
        assert!(
            !cond(RedirectConditionType::GeolocationCityName, None, Some("Paris")).matches(&ctx)
        );

        let future = (now + Duration::hours(1)).to_rfc3339();
        let past = (now - Duration::hours(1)).to_rfc3339();
        assert!(cond(RedirectConditionType::BeforeDate, None, Some(&future)).matches(&ctx));
        assert!(!cond(RedirectConditionType::BeforeDate, None, Some(&past)).matches(&ctx));
        assert!(cond(RedirectConditionType::AfterDate, None, Some(&past)).matches(&ctx));
        assert!(!cond(RedirectConditionType::AfterDate, None, Some(&future)).matches(&ctx));
    }

    #[test]
    fn matcher_respects_priority_and_requires_all_conditions() {
        let mut query = BTreeMap::new();
        query.insert("foo".to_string(), Some("bar".to_string()));
        let ctx = RedirectContext {
            accept_language: Some("en-UK"),
            query_params: query,
            ..RedirectContext::default()
        };

        let rules = vec![
            ShortUrlRedirectRule {
                priority: 2,
                long_url: "https://second.example".to_string(),
                conditions: vec![cond(RedirectConditionType::Language, None, Some("en-UK"))],
            },
            ShortUrlRedirectRule {
                priority: 1,
                long_url: "https://empty-conds.example".to_string(),
                conditions: vec![],
            },
            ShortUrlRedirectRule {
                priority: 3,
                long_url: "https://third.example".to_string(),
                conditions: vec![
                    cond(RedirectConditionType::Language, None, Some("en-UK")),
                    cond(RedirectConditionType::QueryParam, Some("foo"), Some("wrong")),
                ],
            },
        ];

        assert_eq!(
            RedirectRuleMatcher::resolve_long_url("https://default.example", &rules, &ctx),
            "https://second.example"
        );
    }

    #[test]
    fn validates_condition_type_values() {
        assert!(RedirectConditionType::Device.is_valid_value("android"));
        assert!(!RedirectConditionType::Device.is_valid_value("toaster"));
        assert!(RedirectConditionType::Browser.is_valid_value("edge"));
        assert!(!RedirectConditionType::Browser.is_valid_value("netscape"));
        assert!(RedirectConditionType::GeolocationCountryCode.is_valid_value("US"));
        assert!(!RedirectConditionType::GeolocationCountryCode.is_valid_value("XX"));
        assert!(RedirectConditionType::IpAddress.is_valid_value("11.*.33.*"));
        assert!(!RedirectConditionType::IpAddress.is_valid_value("999.1.1.1"));
        assert!(!RedirectConditionType::QueryParam.is_valid_value(""));
        assert!(RedirectConditionType::QueryParam.is_valid_value("foo"));
        assert!(RedirectConditionType::BeforeDate.is_valid_value("2025-01-01"));
        assert!(!RedirectConditionType::BeforeDate.is_valid_value("2025-02-30"));
    }
}
