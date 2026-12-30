use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use url::Url;

use crate::config::UrlShortenerConfig;
use crate::crypto::{MIN_SHORT_CODE_LENGTH, generate_random_short_code, long_url_hash};
use crate::error::{CoreError, CoreResult};
use crate::serde_dates::{atom_date, opt_atom_date};
use crate::tag::normalize_tags;
use crate::visit::{VisitsSummary, crop_utf8_chars};

pub const TITLE_MAX_LENGTH: usize = 512;

/// Tri-state patch field for `PATCH /rest/v{v}/short-urls/{shortCode}`:
/// - `Missing`: key omitted from JSON payload (leave field unchanged)
/// - `Null`: key explicitly set to `null` (clear field)
/// - `Value(T)`: key set to concrete value (update field)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TriState<T> {
    #[default]
    Missing,
    Null,
    Value(T),
}

impl<T> TriState<T> {
    #[must_use]
    pub const fn is_provided(&self) -> bool {
        !matches!(self, Self::Missing)
    }

    #[must_use]
    pub const fn as_option(&self) -> Option<&T> {
        match self {
            Self::Value(v) => Some(v),
            Self::Missing | Self::Null => None,
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for TriState<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Option::<T>::deserialize(deserializer)? {
            Some(v) => Ok(Self::Value(v)),
            None => Ok(Self::Null),
        }
    }
}

impl<T: Serialize> Serialize for TriState<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Missing | Self::Null => serializer.serialize_none(),
            Self::Value(v) => v.serialize(serializer),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShortUrlMode {
    #[default]
    Strict,
    Loose,
}

impl ShortUrlMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Loose => "loose",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortUrlIdentifier {
    pub short_code: String,
    pub domain: Option<String>,
}

impl ShortUrlIdentifier {
    #[must_use]
    pub fn new(short_code: impl Into<String>, domain: Option<String>) -> Self {
        Self { short_code: short_code.into(), domain }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortUrlMeta {
    #[serde(with = "opt_atom_date")]
    pub valid_since: Option<DateTime<Utc>>,
    #[serde(with = "opt_atom_date")]
    pub valid_until: Option<DateTime<Utc>>,
    pub max_visits: Option<u64>,
}

/// REST API representation of a short URL (`ShortUrl.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortUrlDto {
    pub short_code: String,
    pub short_url: String,
    pub long_url: String,
    #[serde(with = "atom_date")]
    pub date_created: DateTime<Utc>,
    pub visits_summary: VisitsSummary,
    pub tags: Vec<String>,
    pub meta: ShortUrlMeta,
    pub domain: Option<String>,
    pub title: Option<String>,
    pub crawlable: bool,
    pub forward_query: bool,
    pub has_redirect_rules: bool,
}

/// Internal/DB representation of a short URL entity.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ShortUrlEntity {
    pub id: i64,
    pub original_url: String,
    pub long_url_hash: [u8; 32],
    pub short_code: String,
    pub date_created: DateTime<Utc>,
    pub valid_since: Option<DateTime<Utc>>,
    pub valid_until: Option<DateTime<Utc>>,
    pub max_visits: Option<u64>,
    pub import_source: Option<String>,
    pub import_original_short_code: Option<String>,
    pub domain_id: Option<i64>,
    pub domain: Option<String>,
    pub author_api_key_id: Option<i64>,
    pub title: Option<String>,
    pub title_was_auto_resolved: bool,
    pub crawlable: bool,
    pub forward_query: bool,
    pub tags: Vec<String>,
    pub visits_summary: VisitsSummary,
    pub has_redirect_rules: bool,
}

impl ShortUrlEntity {
    #[must_use]
    pub fn is_enabled(&self, now: DateTime<Utc>) -> bool {
        if let Some(max) = self.max_visits
            && self.visits_summary.total >= max
        {
            return false;
        }
        if let Some(since) = self.valid_since
            && since > now
        {
            return false;
        }
        if let Some(until) = self.valid_until
            && until < now
        {
            return false;
        }
        true
    }

    #[must_use]
    pub fn to_dto(&self, stringifier: &ShortUrlStringifier) -> ShortUrlDto {
        let short_url = stringifier.stringify(&self.short_code, self.domain.as_deref());
        ShortUrlDto {
            short_code: self.short_code.clone(),
            short_url,
            long_url: self.original_url.clone(),
            date_created: self.date_created,
            visits_summary: self.visits_summary,
            tags: self.tags.clone(),
            meta: ShortUrlMeta {
                valid_since: self.valid_since,
                valid_until: self.valid_until,
                max_visits: self.max_visits,
            },
            domain: self.domain.clone(),
            title: self.title.clone(),
            crawlable: self.crawlable,
            forward_query: self.forward_query,
            has_redirect_rules: self.has_redirect_rules,
        }
    }
}

/// Validated, normalized creation model for creating a short URL.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ShortUrlCreation {
    pub long_url: String,
    pub long_url_hash: [u8; 32],
    pub valid_since: Option<DateTime<Utc>>,
    pub valid_until: Option<DateTime<Utc>>,
    pub max_visits: Option<u64>,
    pub tags: Vec<String>,
    pub title: Option<String>,
    pub title_was_auto_resolved: bool,
    pub crawlable: bool,
    pub forward_query: bool,
    pub custom_slug: Option<String>,
    pub path_prefix: Option<String>,
    pub find_if_exists: bool,
    pub domain: Option<String>,
    pub short_code_length: usize,
    pub mode: ShortUrlMode,
    pub author_api_key_id: Option<i64>,
}

impl ShortUrlCreation {
    /// Resolve the initial `shortCode` (either `pathPrefix + customSlug` or `pathPrefix + random nanoid`).
    #[must_use]
    pub fn generate_short_code(&self) -> String {
        let prefix = self.path_prefix.as_deref().unwrap_or("");
        let slug = match &self.custom_slug {
            Some(c) => c.clone(),
            None => generate_random_short_code(self.short_code_length, self.mode),
        };
        format!("{prefix}{slug}")
    }
}

/// Raw creation input before validation/normalization.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct ShortUrlCreationInput {
    pub long_url: String,
    pub valid_since: Option<DateTime<Utc>>,
    pub valid_until: Option<DateTime<Utc>>,
    pub max_visits: Option<u64>,
    pub tags: Vec<String>,
    pub title: Option<String>,
    pub title_was_auto_resolved: bool,
    pub crawlable: bool,
    pub forward_query: bool,
    pub custom_slug: Option<String>,
    pub path_prefix: Option<String>,
    pub find_if_exists: bool,
    pub domain: Option<String>,
    pub short_code_length: Option<usize>,
    pub author_api_key_id: Option<i64>,
}

/// Validate and normalize creation input according to `UrlShortenerConfig`.
pub fn validate_short_url_creation(
    input: ShortUrlCreationInput,
    cfg: &UrlShortenerConfig,
) -> CoreResult<ShortUrlCreation> {
    let mut errors = Vec::new();

    let validated_long_url = match validate_long_url(&input.long_url) {
        Ok(u) => u,
        Err(reason) => {
            errors.push(("longUrl".to_string(), reason));
            String::new()
        }
    };

    let custom_slug = match input.custom_slug {
        Some(raw) => {
            match normalize_and_validate_slug(&raw, cfg.mode, cfg.multi_segment_slugs_enabled) {
                Ok(s) if s.is_empty() => None,
                Ok(s) => Some(s),
                Err(reason) => {
                    errors.push(("customSlug".to_string(), reason));
                    None
                }
            }
        }
        None => None,
    };

    let path_prefix = match input.path_prefix {
        Some(raw) => {
            match normalize_and_validate_slug(&raw, cfg.mode, cfg.multi_segment_slugs_enabled) {
                Ok(s) if s.is_empty() => None,
                Ok(s) => Some(s),
                Err(reason) => {
                    errors.push(("pathPrefix".to_string(), reason));
                    None
                }
            }
        }
        None => None,
    };

    let short_code_length = match input.short_code_length {
        Some(len) if len < MIN_SHORT_CODE_LENGTH => {
            errors.push((
                "shortCodeLength".to_string(),
                format!("shortCodeLength must be at least {MIN_SHORT_CODE_LENGTH}"),
            ));
            MIN_SHORT_CODE_LENGTH
        }
        Some(len) => len,
        None => cfg.default_short_codes_length.max(MIN_SHORT_CODE_LENGTH),
    };

    if !errors.is_empty() {
        return Err(CoreError::validation(errors));
    }

    let prefix = path_prefix.as_deref().unwrap_or_default();
    let len = custom_slug.as_ref().map_or(short_code_length, |s| s.encode_utf16().count());
    if short_code_length > 255 || prefix.encode_utf16().count().saturating_add(len) > 255 {
        return Err(CoreError::validation(vec![(
            "shortCodeLength".into(),
            "Combined code exceeds 255 characters".into(),
        )]));
    }
    if let Some(slug) = &custom_slug {
        validate_code(&format!("{prefix}{slug}"))?;
    }
    if input.max_visits.is_some_and(|m| m == 0 || i32::try_from(m).is_err()) {
        return Err(CoreError::validation(vec![(
            "maxVisits".into(),
            "Outside supported range".into(),
        )]));
    }
    if let Some(d) = &input.domain
        && !valid_authority(&normalize_domain_authority(d))
    {
        return Err(CoreError::validation(vec![("domain".into(), "Invalid authority".into())]));
    }
    let hash = long_url_hash(&validated_long_url);
    let domain = input.domain.map(|d| normalize_domain_authority(&d)).filter(|d| !d.is_empty());

    Ok(ShortUrlCreation {
        long_url: validated_long_url,
        long_url_hash: hash,
        valid_since: input.valid_since,
        valid_until: input.valid_until,
        max_visits: input.max_visits,
        tags: normalize_tags(&input.tags),
        title: input.title.and_then(|t| crop_title(&t)),
        title_was_auto_resolved: input.title_was_auto_resolved,
        crawlable: input.crawlable,
        forward_query: input.forward_query,
        custom_slug,
        path_prefix,
        find_if_exists: input.find_if_exists,
        domain,
        short_code_length,
        mode: cfg.mode,
        author_api_key_id: input.author_api_key_id,
    })
}

/// Patch struct for `PATCH /rest/v{v}/short-urls/{shortCode}`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortUrlEdition {
    pub long_url: Option<String>,
    #[serde(default)]
    pub valid_since: TriState<DateTime<Utc>>,
    #[serde(default)]
    pub valid_until: TriState<DateTime<Utc>>,
    #[serde(default)]
    pub max_visits: TriState<u64>,
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub title: TriState<String>,
    #[serde(default)]
    pub title_was_auto_resolved: bool,
    pub crawlable: Option<bool>,
    pub forward_query: Option<bool>,
}

/// Validate and normalize a `longUrl` (must be non-empty and parse as a URI with a valid scheme).
pub fn validate_long_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("longUrl cannot be empty".to_string());
    }

    let parsed = Url::parse(trimmed).map_err(|e| format!("invalid URL '{trimmed}': {e}"))?;
    if parsed.scheme().is_empty() {
        return Err("longUrl must include a valid URI scheme".to_string());
    }
    Ok(trimmed.to_string())
}

/// Normalize and validate a `customSlug` or `pathPrefix` according to `ShortUrlMode` and
/// `multi_segment_slugs_enabled`.
pub fn normalize_and_validate_slug(
    raw: &str,
    mode: ShortUrlMode,
    multi_segment_slugs_enabled: bool,
) -> Result<String, String> {
    let mut val = match mode {
        ShortUrlMode::Strict => raw.to_string(),
        ShortUrlMode::Loose => raw.to_lowercase(),
    };
    val = val.replace(' ', "-");
    if multi_segment_slugs_enabled {
        val = val.trim_matches('/').to_string();
    } else {
        val = val.replace('/', "-");
    }

    // URL gen-delimiter reserved characters: : ? # [ ] @ (and / if !multi_segment_slugs_enabled)
    let forbidden = if multi_segment_slugs_enabled { ":?#[]@" } else { ":?#[]@/" };
    if val.chars().any(|c| forbidden.contains(c)) {
        return Err(
            "URL-reserved characters cannot be used in a custom slug or path prefix".to_string()
        );
    }

    Ok(val)
}

/// Crop and trim a short URL title to at most 512 UTF-8 characters (`None` if empty after trim).
#[must_use]
pub fn crop_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() { None } else { Some(crop_utf8_chars(trimmed, TITLE_MAX_LENGTH)) }
}

/// Normalize a domain authority string (`example.com:8080` or `example.com`).
#[must_use]
pub fn normalize_domain_authority(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(rest) = trimmed.strip_prefix("http://").or_else(|| trimmed.strip_prefix("https://"))
    {
        return rest.trim_end_matches('/').to_string();
    }
    trimmed.trim_end_matches('/').to_string()
}

/// Builds public short URLs matching Shlink's `ShortUrlStringifier`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortUrlStringifier {
    pub scheme: &'static str,
    pub default_domain: String,
    pub base_path: String,
}

impl ShortUrlStringifier {
    #[must_use]
    pub fn from_config(default_domain: &str, is_https_enabled: bool, base_path: &str) -> Self {
        Self {
            scheme: if is_https_enabled { "https" } else { "http" },
            default_domain: default_domain.to_string(),
            base_path: normalize_base_path(base_path),
        }
    }

    #[must_use]
    pub fn effective_domain<'a>(&'a self, custom_domain: Option<&'a str>) -> &'a str {
        custom_domain.unwrap_or(&self.default_domain)
    }

    #[must_use]
    pub fn stringify(&self, short_code: &str, custom_domain: Option<&str>) -> String {
        let raw_domain = self.effective_domain(custom_domain);
        if raw_domain.is_empty() {
            return format!("{}:/{}", self.scheme, short_code);
        }

        let (host_and_port, domain_path) = match raw_domain.split_once('/') {
            Some((h, p)) => (h, format!("/{p}")),
            None => (raw_domain, String::new()),
        };

        let clean_domain_path = domain_path.trim_end_matches('/');
        format!(
            "{}://{}{}{}/{}",
            self.scheme, host_and_port, clean_domain_path, self.base_path, short_code
        )
    }
}

/// Normalize `BASE_PATH` to `""` or `"/prefix"` (no trailing slash).
#[must_use]
pub fn normalize_base_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() { String::new() } else { format!("/{trimmed}") }
}

/// Build the final redirect destination URL, forwarding query parameters (excluding `disable_track_param`)
/// when `forward_query == true` and appending optional `extra_path`.
#[must_use]
pub fn build_redirect_url(
    target_long_url: &str,
    request_query: &str,
    forward_query: bool,
    disable_track_param: Option<&str>,
    extra_path: Option<&str>,
) -> String {
    let Ok(mut uri) = Url::parse(target_long_url) else {
        return target_long_url.to_string();
    };

    if let Some(extra) = extra_path
        && !extra.is_empty()
    {
        let current_path = uri.path().trim_end_matches('/');
        let clean_extra =
            if extra.starts_with('/') { extra.to_string() } else { format!("/{extra}") };
        uri.set_path(&format!("{current_path}{clean_extra}"));
    }

    if forward_query && !request_query.trim().is_empty() {
        let mut parts: Vec<String> = uri
            .query()
            .unwrap_or_default()
            .split('&')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let key = |part: &str| {
            url::form_urlencoded::parse(part.as_bytes())
                .next()
                .map(|(k, _)| k.into_owned())
                .unwrap_or_default()
        };
        let mut seen = std::collections::HashSet::new();
        for raw in request_query.split('&').filter(|s| !s.is_empty()) {
            let k = key(raw);
            if disable_track_param == Some(k.as_str()) {
                continue;
            }
            let encoded = raw.replace(' ', "%20");
            if seen.insert(k.clone())
                && let Some(i) = parts.iter().position(|p| key(p) == k)
            {
                parts.retain(|p| key(p) != k);
                parts.insert(i, encoded);
            } else {
                parts.push(encoded);
            }
        }
        uri.set_query((!parts.is_empty()).then(|| parts.join("&")).as_deref());
    }

    uri.to_string()
}

#[must_use]
pub fn valid_authority(d: &str) -> bool {
    if d.is_empty()
        || d.len() > 255
        || d.ends_with(':')
        || !d.bytes().all(|c| c.is_ascii_alphanumeric() || b".-:".contains(&c))
    {
        return false;
    }
    let Ok(url) = Url::parse(&format!("https://{d}")) else { return false };
    url.domain().is_some_and(|s| {
        s.split('.')
            .all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-'))
    })
}

pub fn validate_code(code: &str) -> CoreResult<()> {
    let lower = code.to_ascii_lowercase();
    if code.encode_utf16().count() > 255
        || code.contains(['\\', '?', '#'])
        || code.chars().any(char::is_control)
        || code.split('/').any(|p| {
            matches!(p, "" | "." | "..")
                || p.to_ascii_lowercase().replace("%2e", ".").chars().all(|c| c == '.')
        })
        || matches!(lower.as_str(), "shorten" | "robots.txt" | "admin" | "rest")
        || lower.starts_with("admin/")
        || lower.starts_with("rest/")
        || ["/visits", "/redirect-rules", "/track", "/qr-code"].iter().any(|s| lower.ends_with(s))
    {
        return Err(CoreError::validation(vec![(
            "customSlug".into(),
            "Reserved or invalid short code".into(),
        )]));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stringifier_matches_php_shlink_test_cases() {
        assert_eq!(
            ShortUrlStringifier::from_config("", false, "").stringify("foo", None),
            "http:/foo"
        );
        assert_eq!(
            ShortUrlStringifier::from_config("example.com", false, "").stringify("bar", None),
            "http://example.com/bar"
        );
        assert_eq!(
            ShortUrlStringifier::from_config("example.com", false, "").stringify("グーグル", None),
            "http://example.com/グーグル"
        );
        assert_eq!(
            ShortUrlStringifier::from_config("example.com", false, "").stringify("🦣-🍅", None),
            "http://example.com/🦣-🍅"
        );
        assert_eq!(
            ShortUrlStringifier::from_config("example.com/foo/bar", false, "")
                .stringify("abc", None),
            "http://example.com/foo/bar/abc"
        );
        assert_eq!(
            ShortUrlStringifier::from_config("foo.com", true, "")
                .stringify("baz", Some("mydom.es")),
            "https://mydom.es/baz"
        );
        assert_eq!(
            ShortUrlStringifier::from_config("foo.com", true, "/foo/bar")
                .stringify("baz", Some("mydom.es")),
            "https://mydom.es/foo/bar/baz"
        );
    }

    #[test]
    fn validates_and_normalizes_slugs_and_long_urls() {
        assert!(validate_long_url("").is_err());
        assert!(validate_long_url("   ").is_err());
        assert!(validate_long_url("foo.com").is_err());
        assert!(validate_long_url("https://example.com/a?b=1").is_ok());
        assert!(validate_long_url("mailto:user@example.com").is_ok());
        assert!(validate_long_url("file:///tmp/test").is_ok());
        assert!(validate_long_url("android://app/path").is_ok());
        assert!(validate_long_url("shlink://open").is_ok());

        assert_eq!(
            normalize_and_validate_slug("foo bar-baz", ShortUrlMode::Strict, false).unwrap(),
            "foo-bar-baz"
        );
        assert_eq!(
            normalize_and_validate_slug("foo BAR-baz", ShortUrlMode::Loose, false).unwrap(),
            "foo-bar-baz"
        );
        assert_eq!(
            normalize_and_validate_slug("/foo/bar/baz", ShortUrlMode::Strict, true).unwrap(),
            "foo/bar/baz"
        );
        assert_eq!(
            normalize_and_validate_slug("/foo/bar/baz", ShortUrlMode::Strict, false).unwrap(),
            "-foo-bar-baz"
        );
        assert_eq!(
            normalize_and_validate_slug("🦣 🍅", ShortUrlMode::Loose, false).unwrap(),
            "🦣-🍅"
        );
        assert!(normalize_and_validate_slug("foo?bar", ShortUrlMode::Strict, false).is_err());
        assert!(normalize_and_validate_slug("foo#bar", ShortUrlMode::Strict, false).is_err());
        assert!(normalize_and_validate_slug("foo:bar", ShortUrlMode::Strict, false).is_err());
    }

    #[test]
    fn tristate_deserializes_missing_null_and_value() {
        let missing: ShortUrlEdition = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.title, TriState::Missing);
        assert_eq!(missing.max_visits, TriState::Missing);

        let cleared: ShortUrlEdition =
            serde_json::from_str(r#"{"title": null, "maxVisits": null}"#).unwrap();
        assert_eq!(cleared.title, TriState::Null);
        assert_eq!(cleared.max_visits, TriState::Null);

        let set: ShortUrlEdition =
            serde_json::from_str(r#"{"title": "My Link", "maxVisits": 50}"#).unwrap();
        assert_eq!(set.title, TriState::Value("My Link".to_string()));
        assert_eq!(set.max_visits, TriState::Value(50));
    }

    #[test]
    fn builds_redirect_url_with_forwarded_query_and_extra_path() {
        let out = build_redirect_url(
            "https://example.com/base?a=1&b=old",
            "b=new&c=3&notrack=1",
            true,
            Some("notrack"),
            Some("/sub/page"),
        );
        assert_eq!(out, "https://example.com/base/sub/page?a=1&b=new&c=3");

        let no_fwd = build_redirect_url("https://example.com/base?a=1", "b=2", false, None, None);
        assert_eq!(no_fwd, "https://example.com/base?a=1");
    }

    #[test]
    fn validates_creation_with_prefix_tags_and_title_cropping() {
        let cfg = UrlShortenerConfig {
            default_short_codes_length: 5,
            mode: ShortUrlMode::Loose,
            multi_segment_slugs_enabled: false,
            ..UrlShortenerConfig::default()
        };
        let long_title = format!("  {}  ", "é".repeat(600));
        let creation = validate_short_url_creation(
            ShortUrlCreationInput {
                long_url: "https://example.com".to_string(),
                tags: vec!["Rust Lang".to_string(), "cli".to_string(), "rust-lang".to_string()],
                title: Some(long_title),
                custom_slug: Some("My Slug".to_string()),
                path_prefix: Some("Blog".to_string()),
                short_code_length: Some(4),
                forward_query: true,
                ..ShortUrlCreationInput::default()
            },
            &cfg,
        )
        .unwrap();

        assert_eq!(creation.generate_short_code(), "blogmy-slug");
        assert_eq!(creation.short_code_length, 4);
        assert_eq!(creation.tags, vec!["cli".to_string(), "rust-lang".to_string()]);
        assert_eq!(creation.title.as_ref().unwrap().chars().count(), 512);
    }

    #[test]
    fn rejects_short_code_length_below_minimum() {
        let cfg = UrlShortenerConfig::default();
        for bad_len in [0, 1, 3] {
            let err = validate_short_url_creation(
                ShortUrlCreationInput {
                    long_url: "https://example.com".to_string(),
                    short_code_length: Some(bad_len),
                    ..ShortUrlCreationInput::default()
                },
                &cfg,
            )
            .unwrap_err();
            let pd = err.to_problem_details();
            assert_eq!(pd.status, 400);
            assert_eq!(pd.problem_type, "https://shlink.io/api/error/invalid-data");
            assert_eq!(
                pd.additional.get("invalidElements"),
                Some(&serde_json::json!(["shortCodeLength"]))
            );
        }

        let valid = validate_short_url_creation(
            ShortUrlCreationInput {
                long_url: "https://example.com".to_string(),
                short_code_length: Some(4),
                ..ShortUrlCreationInput::default()
            },
            &cfg,
        )
        .unwrap();
        assert_eq!(valid.short_code_length, 4);
    }
}
