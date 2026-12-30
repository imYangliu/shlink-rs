use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::TrackingConfig;
use crate::ip::anonymize_ip;
use crate::serde_dates::atom_date;
use crate::user_agent::is_crawler;

/// Summary of total, non-bot, and bot visits (`VisitsSummary.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitsSummary {
    pub total: u64,
    pub non_bots: u64,
    pub bots: u64,
}

impl VisitsSummary {
    #[must_use]
    pub const fn from_total_and_non_bots(total: u64, non_bots: u64) -> Self {
        let clamped_non_bots = if non_bots > total { total } else { non_bots };
        Self { total, non_bots: clamped_non_bots, bots: total - clamped_non_bots }
    }

    #[must_use]
    pub const fn empty() -> Self {
        Self { total: 0, non_bots: 0, bots: 0 }
    }
}

/// Global visit summary (`GET /rest/v{v}/visits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitStats {
    pub non_orphan_visits: VisitsSummary,
    pub orphan_visits: VisitsSummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisitType {
    ValidShortUrl,
    Imported,
    InvalidShortUrl,
    BaseUrl,
    #[serde(rename = "regular_404")]
    Regular404,
}

impl VisitType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ValidShortUrl => "valid_short_url",
            Self::Imported => "imported",
            Self::InvalidShortUrl => "invalid_short_url",
            Self::BaseUrl => "base_url",
            Self::Regular404 => "regular_404",
        }
    }

    #[must_use]
    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value {
            "valid_short_url" => Some(Self::ValidShortUrl),
            "imported" => Some(Self::Imported),
            "invalid_short_url" => Some(Self::InvalidShortUrl),
            "base_url" => Some(Self::BaseUrl),
            "regular_404" => Some(Self::Regular404),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrphanVisitType {
    InvalidShortUrl,
    BaseUrl,
    #[serde(rename = "regular_404")]
    Regular404,
}

impl OrphanVisitType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidShortUrl => "invalid_short_url",
            Self::BaseUrl => "base_url",
            Self::Regular404 => "regular_404",
        }
    }

    #[must_use]
    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value {
            "invalid_short_url" => Some(Self::InvalidShortUrl),
            "base_url" => Some(Self::BaseUrl),
            "regular_404" => Some(Self::Regular404),
            _ => None,
        }
    }

    #[must_use]
    pub const fn into_visit_type(self) -> VisitType {
        match self {
            Self::InvalidShortUrl => VisitType::InvalidShortUrl,
            Self::BaseUrl => VisitType::BaseUrl,
            Self::Regular404 => VisitType::Regular404,
        }
    }
}

/// Geolocation payload attached to a visit (`VisitLocation.json`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitLocationDto {
    pub city_name: String,
    pub country_code: String,
    pub country_name: String,
    pub latitude: f64,
    pub longitude: f64,
    pub region_name: String,
    pub timezone: String,
    #[serde(skip_serializing, default)]
    pub is_empty: bool,
}

impl VisitLocationDto {
    #[must_use]
    pub fn new(
        city_name: String,
        country_code: String,
        country_name: String,
        latitude: f64,
        longitude: f64,
        region_name: String,
        timezone: String,
    ) -> Self {
        let is_empty = city_name.is_empty()
            && country_code.is_empty()
            && country_name.is_empty()
            && region_name.is_empty()
            && timezone.is_empty()
            && latitude == 0.0
            && longitude == 0.0;
        Self {
            city_name,
            country_code,
            country_name,
            latitude,
            longitude,
            region_name,
            timezone,
            is_empty,
        }
    }
}

/// Non-orphan visit DTO (`Visit.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitDto {
    pub referer: String,
    #[serde(with = "atom_date")]
    pub date: DateTime<Utc>,
    pub user_agent: String,
    pub visit_location: Option<VisitLocationDto>,
    pub potential_bot: bool,
    pub visited_url: Option<String>,
    pub redirect_url: Option<String>,
}

/// Orphan visit DTO (`OrphanVisit.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrphanVisitDto {
    pub referer: String,
    #[serde(with = "atom_date")]
    pub date: DateTime<Utc>,
    pub user_agent: String,
    pub visit_location: Option<VisitLocationDto>,
    pub potential_bot: bool,
    pub visited_url: Option<String>,
    pub redirect_url: Option<String>,
    #[serde(rename = "type")]
    pub visit_type: VisitType,
}

/// Safely crop a UTF-8 string to at most `max_chars` Unicode scalar values.
#[must_use]
pub fn crop_utf8_chars(value: &str, max_chars: usize) -> String {
    match value.char_indices().nth(max_chars) {
        Some((idx, _)) => value[..idx].to_string(),
        None => value.to_string(),
    }
}

/// Captured HTTP visitor metadata before persistence, enforcing Shlink field limits and privacy flags.
#[derive(Debug, Clone, PartialEq)]
pub struct Visitor {
    pub user_agent: String,
    pub referer: String,
    pub remote_address: Option<String>,
    pub visited_url: String,
    pub potential_bot: bool,
    pub geolocation: Option<VisitLocationDto>,
    pub redirect_url: Option<String>,
}

impl Visitor {
    pub const USER_AGENT_MAX_LENGTH: usize = 512;
    pub const REFERER_MAX_LENGTH: usize = 1024;
    pub const REMOTE_ADDRESS_MAX_LENGTH: usize = 256;
    pub const VISITED_URL_MAX_LENGTH: usize = 2048;
    pub const REDIRECT_URL_MAX_LENGTH: usize = 2048;

    #[must_use]
    pub fn from_params(
        user_agent: &str,
        referer: &str,
        remote_address: Option<&str>,
        visited_url: &str,
        geolocation: Option<VisitLocationDto>,
        redirect_url: Option<&str>,
    ) -> Self {
        let potential_bot = is_crawler(user_agent);
        Self {
            user_agent: crop_utf8_chars(user_agent, Self::USER_AGENT_MAX_LENGTH),
            referer: crop_utf8_chars(referer, Self::REFERER_MAX_LENGTH),
            remote_address: remote_address
                .map(|ip| crop_utf8_chars(ip, Self::REMOTE_ADDRESS_MAX_LENGTH)),
            visited_url: crop_utf8_chars(visited_url, Self::VISITED_URL_MAX_LENGTH),
            potential_bot,
            geolocation,
            redirect_url: redirect_url.map(|u| crop_utf8_chars(u, Self::REDIRECT_URL_MAX_LENGTH)),
        }
    }

    #[must_use]
    pub fn empty() -> Self {
        Self::from_params("", "", None, "", None, None)
    }

    #[must_use]
    pub fn normalize_for_tracking(mut self, opts: &TrackingConfig) -> Self {
        if opts.disable_ua_tracking {
            self.user_agent.clear();
        }
        if opts.disable_referrer_tracking {
            self.referer.clear();
        }
        if opts.disable_ip_tracking {
            self.remote_address = None;
            self.geolocation = None;
        } else if opts.anonymize_remote_addr {
            self.remote_address = self.remote_address.as_deref().and_then(anonymize_ip);
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GeolocationDbUpdateStatus {
    #[serde(rename = "in-progress")]
    InProgress,
    #[serde(rename = "success")]
    Success,
    #[serde(rename = "error")]
    Error,
}

impl GeolocationDbUpdateStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in-progress",
            Self::Success => "success",
            Self::Error => "error",
        }
    }

    #[must_use]
    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value {
            "in-progress" => Some(Self::InProgress),
            "success" => Some(Self::Success),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeolocationDbUpdate {
    pub id: i64,
    #[serde(with = "atom_date")]
    pub date_created: DateTime<Utc>,
    pub date_updated: Option<DateTime<Utc>>,
    pub status: GeolocationDbUpdateStatus,
    pub error: Option<String>,
    pub reason: String,
    pub filesystem_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visitor_crops_utf8_safely_and_anonymizes() {
        let long_ua = "🚀".repeat(600);
        let long_ref = "r".repeat(1200);
        let long_url = "https://example.com/".to_string() + &"a".repeat(2100);
        let visitor = Visitor::from_params(
            &long_ua,
            &long_ref,
            Some("1.2.3.4"),
            &long_url,
            None,
            Some(&long_url),
        );

        assert_eq!(visitor.user_agent.chars().count(), 512);
        assert_eq!(visitor.referer.chars().count(), 1024);
        assert_eq!(visitor.visited_url.chars().count(), 2048);
        assert_eq!(visitor.redirect_url.as_ref().unwrap().chars().count(), 2048);

        let tracking = TrackingConfig { anonymize_remote_addr: true, ..TrackingConfig::default() };
        let normalized = visitor.normalize_for_tracking(&tracking);
        assert_eq!(normalized.remote_address.as_deref(), Some("1.2.3.0"));
    }

    #[test]
    fn visits_summary_computes_bots() {
        let summary = VisitsSummary::from_total_and_non_bots(10, 7);
        assert_eq!(summary.total, 10);
        assert_eq!(summary.non_bots, 7);
        assert_eq!(summary.bots, 3);
    }

    #[test]
    fn visit_and_orphan_visit_types_round_trip_serde_names() {
        for (variant, expected) in [
            (VisitType::ValidShortUrl, "\"valid_short_url\""),
            (VisitType::Imported, "\"imported\""),
            (VisitType::InvalidShortUrl, "\"invalid_short_url\""),
            (VisitType::BaseUrl, "\"base_url\""),
            (VisitType::Regular404, "\"regular_404\""),
        ] {
            let serialized = serde_json::to_string(&variant).unwrap();
            assert_eq!(serialized, expected);
            assert_eq!(serde_json::from_str::<VisitType>(&serialized).unwrap(), variant);
        }

        for (variant, expected) in [
            (OrphanVisitType::InvalidShortUrl, "\"invalid_short_url\""),
            (OrphanVisitType::BaseUrl, "\"base_url\""),
            (OrphanVisitType::Regular404, "\"regular_404\""),
        ] {
            let serialized = serde_json::to_string(&variant).unwrap();
            assert_eq!(serialized, expected);
            assert_eq!(serde_json::from_str::<OrphanVisitType>(&serialized).unwrap(), variant);
        }
    }
}
