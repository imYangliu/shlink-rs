use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::Value;
use shlink_core::importer::{
    ImportResult, ImportSource, ImportedOrphanVisit, ImportedRedirectCondition,
    ImportedRedirectRule, ImportedShortUrl, ImportedShortUrlMeta, ImportedVisit,
};
use shlink_core::redirect_rule::RedirectConditionType;
use shlink_core::serde_dates::parse_iso_datetime;
use shlink_core::tag::normalize_tags;
use shlink_core::visit::{OrphanVisitType, VisitLocationDto};
use url::Url;

use crate::error::{IntegrationError, IntegrationResult};

fn clean_import_input(raw: &str) -> &str {
    raw.trim_start_matches('\u{feff}').trim()
}

/// Parse raw text/JSON/CSV import payload for the given `ImportSource`.
pub fn parse_import(source: &ImportSource, raw: &str) -> IntegrationResult<ImportResult> {
    let trimmed = clean_import_input(raw);
    if trimmed.is_empty() {
        return Ok(ImportResult::default());
    }

    match source {
        ImportSource::Csv => import_from_csv(trimmed),
        ImportSource::Shlink => import_from_shlink_json(trimmed),
        ImportSource::Bitly => {
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                import_from_bitly_json(trimmed)
            } else {
                import_from_bitly_csv(trimmed)
            }
        }
        ImportSource::Yourls => {
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                import_from_yourls_json(trimmed)
            } else {
                import_from_yourls_csv(trimmed)
            }
        }
    }
}

/// Fetch raw import content from a remote URL (helper for CLI `short-url:import --url`).
pub async fn fetch_import_content(
    url: &str,
    bearer_token: Option<&str>,
) -> IntegrationResult<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| IntegrationError::Http(format!("failed to build HTTP client: {e}")))?;

    let mut req = client.get(url);
    if let Some(token) = bearer_token.filter(|t| !t.trim().is_empty()) {
        req = req.bearer_auth(token.trim());
    }

    let resp = req
        .send()
        .await
        .map_err(|e| IntegrationError::Importer(format!("failed fetching '{url}': {e}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(IntegrationError::Importer(format!(
            "import URL '{url}' returned status {status}: {body}"
        )));
    }

    resp.text()
        .await
        .map_err(|e| IntegrationError::Importer(format!("failed reading response body: {e}")))
}

struct CsvColumns {
    long_url: usize,
    short_code: Option<usize>,
    short_url: Option<usize>,
    tags: Option<usize>,
    domain: Option<usize>,
    title: Option<usize>,
    created: Option<usize>,
    valid_since: Option<usize>,
    valid_until: Option<usize>,
    max_visits: Option<usize>,
}

impl CsvColumns {
    fn from_headers(headers: &csv::StringRecord) -> IntegrationResult<Self> {
        let map = build_header_index(headers);
        let long_url =
            find_header(&map, &["longurl", "url", "destination", "destinationurl", "target"])
                .ok_or_else(|| {
                    IntegrationError::Importer(
                        "CSV export is missing a 'longUrl' / 'url' column".to_string(),
                    )
                })?;
        Ok(Self {
            long_url,
            short_code: find_header(&map, &["shortcode", "code", "slug", "customslug"]),
            short_url: find_header(&map, &["shorturl", "link"]),
            tags: find_header(&map, &["tags", "tag"]),
            domain: find_header(&map, &["domain", "host"]),
            title: find_header(&map, &["title"]),
            created: find_header(
                &map,
                &["createdat", "datecreated", "created", "timestamp", "date"],
            ),
            valid_since: find_header(&map, &["validsince"]),
            valid_until: find_header(&map, &["validuntil"]),
            max_visits: find_header(&map, &["maxvisits"]),
        })
    }

    fn parse_record(&self, record: &csv::StringRecord) -> Option<ImportedShortUrl> {
        let long_url = record.get(self.long_url).unwrap_or("").trim().to_string();
        if long_url.is_empty() {
            return None;
        }

        let mut domain = self
            .domain
            .and_then(|i| record.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut short_code =
            self.short_code.and_then(|i| record.get(i)).map_or("", str::trim).to_string();

        if short_code.is_empty()
            && let Some(su) = self.short_url.and_then(|i| record.get(i))
        {
            let (parsed_domain, parsed_code) = split_short_url_or_id(su, &[]);
            short_code = parsed_code;
            if domain.is_none() {
                domain = parsed_domain;
            }
        }

        let tags = self.tags.and_then(|i| record.get(i)).map(split_tags_field).unwrap_or_default();

        let title = self
            .title
            .and_then(|i| record.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let created_at = self
            .created
            .and_then(|i| record.get(i))
            .and_then(parse_flexible_datetime)
            .unwrap_or_else(Utc::now);

        Some(ImportedShortUrl {
            source: ImportSource::Csv,
            long_url,
            short_code,
            created_at,
            domain,
            tags,
            title,
            meta: ImportedShortUrlMeta {
                valid_since: self
                    .valid_since
                    .and_then(|i| record.get(i))
                    .and_then(parse_flexible_datetime),
                valid_until: self
                    .valid_until
                    .and_then(|i| record.get(i))
                    .and_then(parse_flexible_datetime),
                max_visits: self
                    .max_visits
                    .and_then(|i| record.get(i))
                    .and_then(|s| s.trim().parse::<u64>().ok()),
            },
            visits: Vec::new(),
            redirect_rules: Vec::new(),
        })
    }
}

/// Parse a generic CSV export (`longUrl`, `shortCode`, `tags`, `domain`, `title`, `createdAt`, etc.)
/// using flexible case- and separator-insensitive header matching.
pub fn import_from_csv(data: &str) -> IntegrationResult<ImportResult> {
    let cleaned = clean_import_input(data);
    if cleaned.is_empty() {
        return Ok(ImportResult::default());
    }

    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(cleaned.as_bytes());

    let headers = reader
        .headers()
        .map_err(|e| IntegrationError::Importer(format!("invalid CSV headers: {e}")))?
        .clone();
    let cols = CsvColumns::from_headers(&headers)?;

    let mut urls = Vec::new();
    for (row_num, record_res) in reader.records().enumerate() {
        let record = record_res.map_err(|e| {
            IntegrationError::Importer(format!("invalid CSV record at row {}: {e}", row_num + 2))
        })?;
        if let Some(url) = cols.parse_record(&record) {
            urls.push(url);
        }
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new() })
}

/// Parse an official Shlink JSON export (short URLs, tags, redirect rules, visits, and orphan visits).
pub fn import_from_shlink_json(data: &str) -> IntegrationResult<ImportResult> {
    let cleaned = clean_import_input(data);
    if cleaned.is_empty() {
        return Ok(ImportResult::default());
    }

    let root: Value = serde_json::from_str(cleaned)
        .map_err(|e| IntegrationError::Importer(format!("invalid Shlink JSON: {e}")))?;

    let (raw_urls, raw_orphans) = match root {
        Value::Array(arr) => (arr, Vec::new()),
        Value::Object(mut obj) => {
            let extract = |v: Value| match v {
                Value::Array(a) => Ok(a),
                Value::Object(mut o) => o
                    .remove("data")
                    .and_then(|d| d.as_array().cloned())
                    .ok_or_else(|| IntegrationError::Importer("Expected data array".into())),
                _ => Err(IntegrationError::Importer("Invalid import list".into())),
            };
            let links = obj
                .remove("shortUrls")
                .or_else(|| obj.remove("shlinkUrls"))
                .or_else(|| obj.remove("urls"));
            let visits = obj.remove("orphanVisits");
            if links.is_none() && visits.is_none() {
                return Err(IntegrationError::Importer("Unrecognized Shlink export".into()));
            }
            let urls = links.map(extract).transpose()?.unwrap_or_default();
            let orphans = visits.map(extract).transpose()?.unwrap_or_default();
            (urls, orphans)
        }
        _ => {
            return Err(IntegrationError::Importer(
                "Shlink JSON must be an object or array".to_string(),
            ));
        }
    };

    let mut shlink_urls = Vec::with_capacity(raw_urls.len());
    for item in raw_urls {
        if let Some(url) = parse_shlink_url_item(item)? {
            shlink_urls.push(url);
        }
    }
    let orphan_visits = raw_orphans
        .into_iter()
        .map(parse_shlink_orphan_item)
        .collect::<IntegrationResult<Vec<_>>>()?;

    Ok(ImportResult { shlink_urls, orphan_visits })
}

fn parse_shlink_url_item(item: Value) -> IntegrationResult<Option<ImportedShortUrl>> {
    let parsed: ShlinkJsonUrl = serde_json::from_value(item)
        .map_err(|e| IntegrationError::Importer(format!("invalid Shlink short URL item: {e}")))?;

    let long_url = parsed.long_url.trim().to_string();
    if long_url.is_empty() {
        return Ok(None);
    }

    let created_at = parsed
        .date_created
        .as_deref()
        .or(parsed.created_at.as_deref())
        .and_then(parse_flexible_datetime)
        .unwrap_or_else(Utc::now);

    let meta_obj = parsed.meta.unwrap_or_default();
    let valid_since = meta_obj
        .valid_since
        .as_deref()
        .or(parsed.valid_since.as_deref())
        .and_then(parse_flexible_datetime);
    let valid_until = meta_obj
        .valid_until
        .as_deref()
        .or(parsed.valid_until.as_deref())
        .and_then(parse_flexible_datetime);
    let max_visits = meta_obj.max_visits.or(parsed.max_visits);

    if parsed.visits.iter().any(|v| v.date.as_deref().and_then(parse_flexible_datetime).is_none()) {
        return Err(IntegrationError::Importer("Imported visits require a valid date".into()));
    }
    let visits = parsed
        .visits
        .into_iter()
        .map(|v| ImportedVisit {
            referer: v.referer.unwrap_or_default(),
            user_agent: v.user_agent.unwrap_or_default(),
            date: v.date.as_deref().and_then(parse_flexible_datetime).unwrap_or_else(Utc::now),
            location: v.visit_location.or(v.location).map(Into::into),
        })
        .collect();

    if parsed.redirect_rules.iter().any(|r| {
        r.conditions.is_empty()
            || r.conditions
                .iter()
                .any(|c| RedirectConditionType::from_str_opt(&c.condition_type).is_none())
    }) {
        return Err(IntegrationError::Importer("Invalid redirect condition".into()));
    }
    let redirect_rules = parsed
        .redirect_rules
        .into_iter()
        .filter_map(|r| {
            let conditions: Vec<ImportedRedirectCondition> = r
                .conditions
                .into_iter()
                .filter_map(|c| {
                    RedirectConditionType::from_str_opt(&c.condition_type).map(|ct| {
                        ImportedRedirectCondition {
                            condition_type: ct,
                            match_key: c.match_key,
                            match_value: c.match_value,
                        }
                    })
                })
                .collect();
            if conditions.is_empty() {
                None
            } else {
                Some(ImportedRedirectRule { long_url: r.long_url, conditions })
            }
        })
        .collect();

    Ok(Some(ImportedShortUrl {
        source: ImportSource::Shlink,
        long_url,
        short_code: parsed.short_code,
        created_at,
        domain: parsed.domain.filter(|d| !d.trim().is_empty()),
        tags: normalize_tags(&parsed.tags),
        title: parsed.title.filter(|t| !t.trim().is_empty()),
        meta: ImportedShortUrlMeta { valid_since, valid_until, max_visits },
        visits,
        redirect_rules,
    }))
}

fn parse_shlink_orphan_item(item: Value) -> IntegrationResult<ImportedOrphanVisit> {
    let parsed: ShlinkJsonOrphanVisit = serde_json::from_value(item).map_err(|e| {
        IntegrationError::Importer(format!("invalid Shlink orphan visit item: {e}"))
    })?;
    let orphan_type = parsed
        .visit_type
        .as_deref()
        .and_then(OrphanVisitType::from_str_opt)
        .unwrap_or(OrphanVisitType::InvalidShortUrl);

    Ok(ImportedOrphanVisit {
        referer: parsed.referer.unwrap_or_default(),
        user_agent: parsed.user_agent.unwrap_or_default(),
        date: parsed.date.as_deref().and_then(parse_flexible_datetime).ok_or_else(|| {
            IntegrationError::Importer("Imported orphan visits require a valid date".into())
        })?,
        location: parsed.visit_location.or(parsed.location).map(Into::into),
        visited_url: parsed.visited_url,
        orphan_type,
    })
}

/// Parse a Bitly JSON export (`{ "links": [...] }` or `[...]`).
pub fn import_from_bitly_json(data: &str) -> IntegrationResult<ImportResult> {
    let cleaned = clean_import_input(data);
    if cleaned.is_empty() {
        return Ok(ImportResult::default());
    }

    let root: Value = serde_json::from_str(cleaned)
        .map_err(|e| IntegrationError::Importer(format!("invalid Bitly JSON: {e}")))?;

    let raw_links = match root {
        Value::Array(arr) => arr,
        Value::Object(mut obj) => {
            obj.remove("links").and_then(|v| v.as_array().cloned()).unwrap_or_default()
        }
        _ => {
            return Err(IntegrationError::Importer(
                "Bitly JSON must be an object or array".to_string(),
            ));
        }
    };

    let mut urls = Vec::with_capacity(raw_links.len());
    for item in raw_links {
        let parsed: BitlyJsonLink = serde_json::from_value(item)
            .map_err(|e| IntegrationError::Importer(format!("invalid Bitly link item: {e}")))?;

        let long_url = parsed.long_url.or(parsed.long_url_camel).or(parsed.url).unwrap_or_default();
        if long_url.trim().is_empty() {
            continue;
        }

        let raw_id = parsed.id.as_deref().or(parsed.link.as_deref()).unwrap_or("");
        let (domain, short_code) = split_short_url_or_id(raw_id, &["bit.ly", "bitly.com", "j.mp"]);

        let created_at =
            parsed.created_at.as_deref().and_then(parse_flexible_datetime).unwrap_or_else(Utc::now);

        urls.push(ImportedShortUrl {
            source: ImportSource::Bitly,
            long_url,
            short_code,
            created_at,
            domain,
            tags: normalize_tags(&parsed.tags),
            title: parsed.title.filter(|t| !t.trim().is_empty()),
            meta: ImportedShortUrlMeta { valid_since: None, valid_until: None, max_visits: None },
            visits: Vec::new(),
            redirect_rules: Vec::new(),
        });
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new() })
}

/// Parse a Bitly CSV export (`link`/`bitlink`, `long_url`/`url`, `title`, `created_at`/`created`, `tags`).
pub fn import_from_bitly_csv(data: &str) -> IntegrationResult<ImportResult> {
    let cleaned = clean_import_input(data);
    if cleaned.is_empty() {
        return Ok(ImportResult::default());
    }

    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(cleaned.as_bytes());

    let headers = reader
        .headers()
        .map_err(|e| IntegrationError::Importer(format!("invalid Bitly CSV headers: {e}")))?
        .clone();
    let header_map = build_header_index(&headers);

    let long_url_idx = find_header(&header_map, &["longurl", "destinationurl", "url", "targeturl"])
        .ok_or_else(|| {
            IntegrationError::Importer("Bitly CSV is missing a 'long_url' column".to_string())
        })?;
    let link_idx = find_header(&header_map, &["link", "bitlink", "id", "shorturl"]);
    let title_idx = find_header(&header_map, &["title"]);
    let created_idx = find_header(&header_map, &["createdat", "created", "date"]);
    let tags_idx = find_header(&header_map, &["tags", "tag"]);

    let mut urls = Vec::new();
    for (row_num, record_res) in reader.records().enumerate() {
        let record = record_res.map_err(|e| {
            IntegrationError::Importer(format!(
                "invalid Bitly CSV record at row {}: {e}",
                row_num + 2
            ))
        })?;
        let long_url = record.get(long_url_idx).unwrap_or("").trim().to_string();
        if long_url.is_empty() {
            continue;
        }

        let raw_link = link_idx.and_then(|i| record.get(i)).unwrap_or("");
        let (domain, short_code) =
            split_short_url_or_id(raw_link, &["bit.ly", "bitly.com", "j.mp"]);

        let title = title_idx
            .and_then(|i| record.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let created_at = created_idx
            .and_then(|i| record.get(i))
            .and_then(parse_flexible_datetime)
            .unwrap_or_else(Utc::now);
        let tags = tags_idx.and_then(|i| record.get(i)).map(split_tags_field).unwrap_or_default();

        urls.push(ImportedShortUrl {
            source: ImportSource::Bitly,
            long_url,
            short_code,
            created_at,
            domain,
            tags,
            title,
            meta: ImportedShortUrlMeta { valid_since: None, valid_until: None, max_visits: None },
            visits: Vec::new(),
            redirect_rules: Vec::new(),
        });
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new() })
}

/// Parse a Yourls JSON export (supports array of link objects, `{ "links": [...] }`, or
/// `{ "links": { "<keyword>": { ... } } }` / top-level keyword map).
pub fn import_from_yourls_json(data: &str) -> IntegrationResult<ImportResult> {
    let cleaned = clean_import_input(data);
    if cleaned.is_empty() {
        return Ok(ImportResult::default());
    }

    let root: Value = serde_json::from_str(cleaned)
        .map_err(|e| IntegrationError::Importer(format!("invalid Yourls JSON: {e}")))?;

    let items: Vec<(Option<String>, Value)> = match root {
        Value::Array(arr) => arr.into_iter().map(|v| (None, v)).collect(),
        Value::Object(mut obj) => {
            if let Some(links) = obj.remove("links").or_else(|| obj.remove("urls")) {
                match links {
                    Value::Array(arr) => arr.into_iter().map(|v| (None, v)).collect(),
                    Value::Object(map) => map.into_iter().map(|(k, v)| (Some(k), v)).collect(),
                    _ => Vec::new(),
                }
            } else {
                obj.into_iter().map(|(k, v)| (Some(k), v)).collect()
            }
        }
        _ => {
            return Err(IntegrationError::Importer(
                "Yourls JSON must be an object or array".to_string(),
            ));
        }
    };

    let mut urls = Vec::with_capacity(items.len());
    for (fallback_keyword, val) in items {
        let parsed: YourlsJsonLink = serde_json::from_value(val)
            .map_err(|e| IntegrationError::Importer(format!("invalid Yourls item: {e}")))?;

        let long_url = parsed.url.or(parsed.long_url).unwrap_or_default().trim().to_string();
        if long_url.is_empty() {
            continue;
        }

        let short_code = parsed
            .keyword
            .or(parsed.short_code)
            .or(fallback_keyword)
            .unwrap_or_default()
            .trim()
            .to_string();

        let created_at = parsed
            .timestamp
            .as_deref()
            .or(parsed.created_at.as_deref())
            .and_then(parse_flexible_datetime)
            .unwrap_or_else(Utc::now);

        urls.push(ImportedShortUrl {
            source: ImportSource::Yourls,
            long_url,
            short_code,
            created_at,
            domain: parsed.domain.filter(|d| !d.trim().is_empty()),
            tags: Vec::new(),
            title: parsed.title.filter(|t| !t.trim().is_empty()),
            meta: ImportedShortUrlMeta { valid_since: None, valid_until: None, max_visits: None },
            visits: Vec::new(),
            redirect_rules: Vec::new(),
        });
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new() })
}

/// Parse a Yourls CSV export (`keyword`, `url`, `title`, `timestamp`, ...).
pub fn import_from_yourls_csv(data: &str) -> IntegrationResult<ImportResult> {
    let cleaned = clean_import_input(data);
    if cleaned.is_empty() {
        return Ok(ImportResult::default());
    }

    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(cleaned.as_bytes());

    let headers = reader
        .headers()
        .map_err(|e| IntegrationError::Importer(format!("invalid Yourls CSV headers: {e}")))?
        .clone();
    let header_map = build_header_index(&headers);

    let url_idx = find_header(&header_map, &["url", "longurl"]).ok_or_else(|| {
        IntegrationError::Importer("Yourls CSV is missing a 'url' column".to_string())
    })?;
    let keyword_idx = find_header(&header_map, &["keyword", "shortcode", "code"]);
    let title_idx = find_header(&header_map, &["title"]);
    let ts_idx = find_header(&header_map, &["timestamp", "createdat", "date"]);

    let mut urls = Vec::new();
    for (row_num, record_res) in reader.records().enumerate() {
        let record = record_res.map_err(|e| {
            IntegrationError::Importer(format!(
                "invalid Yourls CSV record at row {}: {e}",
                row_num + 2
            ))
        })?;
        let long_url = record.get(url_idx).unwrap_or("").trim().to_string();
        if long_url.is_empty() {
            continue;
        }

        let short_code = keyword_idx.and_then(|i| record.get(i)).map_or("", str::trim).to_string();
        let title = title_idx
            .and_then(|i| record.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let created_at = ts_idx
            .and_then(|i| record.get(i))
            .and_then(parse_flexible_datetime)
            .unwrap_or_else(Utc::now);

        urls.push(ImportedShortUrl {
            source: ImportSource::Yourls,
            long_url,
            short_code,
            created_at,
            domain: None,
            tags: Vec::new(),
            title,
            meta: ImportedShortUrlMeta { valid_since: None, valid_until: None, max_visits: None },
            visits: Vec::new(),
            redirect_rules: Vec::new(),
        });
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new() })
}

fn build_header_index(headers: &csv::StringRecord) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for (idx, h) in headers.iter().enumerate() {
        let normalized = normalize_header_name(h);
        map.entry(normalized).or_insert(idx);
    }
    map
}

fn normalize_header_name(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('\u{feff}')
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn find_header(map: &HashMap<String, usize>, candidates: &[&str]) -> Option<usize> {
    candidates.iter().find_map(|c| map.get(*c).copied())
}

fn split_tags_field(raw: &str) -> Vec<String> {
    let parts: Vec<String> = raw
        .split([',', '|', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    normalize_tags(&parts)
}

fn split_short_url_or_id(raw: &str, default_domains: &[&str]) -> (Option<String>, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, String::new());
    }

    if trimmed.contains("://")
        && let Ok(parsed) = Url::parse(trimmed)
    {
        let host_only = parsed.host_str();
        let authority = host_only.map(|h| match parsed.port() {
            Some(port) => format!("{h}:{port}"),
            None => h.to_string(),
        });
        let code = parsed.path().trim_matches('/').to_string();
        let is_default =
            host_only.is_some_and(|h| default_domains.iter().any(|d| h.eq_ignore_ascii_case(d)));
        let domain = if is_default { None } else { authority };
        return (domain, code);
    }

    if let Some((host, path)) = trimmed.split_once('/') {
        let host_trimmed = host.trim();
        let host_only = host_trimmed.split_once(':').map_or(host_trimmed, |(h, _)| h);
        let code = path.trim_matches('/').to_string();
        let domain = if default_domains.iter().any(|d| host_only.eq_ignore_ascii_case(d))
            || host_trimmed.is_empty()
        {
            None
        } else {
            Some(host_trimmed.to_string())
        };
        return (domain, code);
    }

    (None, trimmed.to_string())
}

fn parse_flexible_datetime(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(dt) = parse_iso_datetime(trimmed) {
        return Some(dt);
    }

    // Bitly uses `%Y-%m-%dT%H:%M:%S%z` without colon (`+0000`).
    for fmt in ["%Y-%m-%dT%H:%M:%S%z", "%Y-%m-%d %H:%M:%S%z", "%Y-%m-%dT%H:%M:%S%.f%z"] {
        if let Ok(dt) = DateTime::parse_from_str(trimmed, fmt) {
            return Some(dt.with_timezone(&Utc));
        }
    }

    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y/%m/%d %H:%M:%S") {
        return Some(ndt.and_utc());
    }

    if let Ok(epoch) = trimmed.parse::<i64>() {
        return Utc.timestamp_opt(epoch, 0).single();
    }

    None
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShlinkJsonUrl {
    long_url: String,
    short_code: String,
    date_created: Option<String>,
    created_at: Option<String>,
    domain: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    title: Option<String>,
    meta: Option<ShlinkJsonMeta>,
    valid_since: Option<String>,
    valid_until: Option<String>,
    max_visits: Option<u64>,
    #[serde(default)]
    visits: Vec<ShlinkJsonVisit>,
    #[serde(default)]
    redirect_rules: Vec<ShlinkJsonRule>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShlinkJsonMeta {
    valid_since: Option<String>,
    valid_until: Option<String>,
    max_visits: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShlinkJsonVisit {
    referer: Option<String>,
    user_agent: Option<String>,
    date: Option<String>,
    visit_location: Option<ShlinkJsonLocation>,
    location: Option<ShlinkJsonLocation>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShlinkJsonOrphanVisit {
    referer: Option<String>,
    user_agent: Option<String>,
    date: Option<String>,
    visit_location: Option<ShlinkJsonLocation>,
    location: Option<ShlinkJsonLocation>,
    visited_url: Option<String>,
    #[serde(rename = "type")]
    visit_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShlinkJsonLocation {
    #[serde(default)]
    city_name: String,
    #[serde(default)]
    country_code: String,
    #[serde(default)]
    country_name: String,
    #[serde(default)]
    latitude: f64,
    #[serde(default)]
    longitude: f64,
    #[serde(default)]
    region_name: String,
    #[serde(default)]
    timezone: String,
}

impl From<ShlinkJsonLocation> for VisitLocationDto {
    fn from(loc: ShlinkJsonLocation) -> Self {
        Self::new(
            loc.city_name,
            loc.country_code,
            loc.country_name,
            loc.latitude,
            loc.longitude,
            loc.region_name,
            loc.timezone,
        )
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShlinkJsonRule {
    long_url: String,
    #[serde(default)]
    conditions: Vec<ShlinkJsonCondition>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShlinkJsonCondition {
    #[serde(rename = "type")]
    condition_type: String,
    match_key: Option<String>,
    match_value: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BitlyJsonLink {
    id: Option<String>,
    link: Option<String>,
    long_url: Option<String>,
    #[serde(rename = "longUrl")]
    long_url_camel: Option<String>,
    url: Option<String>,
    created_at: Option<String>,
    title: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct YourlsJsonLink {
    keyword: Option<String>,
    #[serde(rename = "shortCode")]
    short_code: Option<String>,
    url: Option<String>,
    #[serde(rename = "longUrl")]
    long_url: Option<String>,
    title: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "createdAt")]
    created_at: Option<String>,
    domain: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_flexible_csv() {
        let csv_data = "\
longUrl,shortCode,tags,domain,title,createdAt
https://example.com/1,abc,\"Rust, Web\",s.test,Example One,2026-01-02T03:04:05+00:00
https://example.com/2,,cli|tools,,Example Two,2026-02-01
";
        let res = parse_import(&ImportSource::Csv, csv_data).unwrap();
        assert_eq!(res.shlink_urls.len(), 2);

        let u1 = &res.shlink_urls[0];
        assert_eq!(u1.long_url, "https://example.com/1");
        assert_eq!(u1.short_code, "abc");
        assert_eq!(u1.tags, vec!["rust", "web"]);
        assert_eq!(u1.domain.as_deref(), Some("s.test"));
        assert_eq!(u1.title.as_deref(), Some("Example One"));

        let u2 = &res.shlink_urls[1];
        assert_eq!(u2.short_code, "");
        assert_eq!(u2.tags, vec!["cli", "tools"]);
        assert_eq!(u2.domain, None);
    }

    #[test]
    fn imports_full_shlink_json_with_rules_visits_and_orphans() {
        let json_data = r#"{
            "shortUrls": [
                {
                    "shortCode": "rust",
                    "longUrl": "https://www.rust-lang.org",
                    "dateCreated": "2026-01-10T12:00:00+00:00",
                    "tags": ["Lang", "System"],
                    "domain": null,
                    "title": "Rust",
                    "meta": { "validSince": null, "validUntil": null, "maxVisits": 100 },
                    "redirectRules": [
                        {
                            "longUrl": "https://www.rust-lang.org/es",
                            "conditions": [
                                { "type": "language", "matchKey": null, "matchValue": "es-ES" }
                            ]
                        }
                    ],
                    "visits": [
                        {
                            "referer": "https://google.com",
                            "userAgent": "Mozilla/5.0",
                            "date": "2026-01-11T10:00:00+00:00",
                            "visitLocation": {
                                "cityName": "Madrid",
                                "countryCode": "ES",
                                "countryName": "Spain",
                                "latitude": 40.4,
                                "longitude": -3.7,
                                "regionName": "Madrid",
                                "timezone": "Europe/Madrid"
                            }
                        }
                    ]
                }
            ],
            "orphanVisits": [
                {
                    "referer": "",
                    "userAgent": "curl/8.0",
                    "date": "2026-01-12T00:00:00+00:00",
                    "visitedUrl": "https://s.test/missing",
                    "type": "invalid_short_url"
                }
            ]
        }"#;

        let res = parse_import(&ImportSource::Shlink, json_data).unwrap();
        assert_eq!(res.shlink_urls.len(), 1);
        assert_eq!(res.orphan_visits.len(), 1);

        let url = &res.shlink_urls[0];
        assert_eq!(url.short_code, "rust");
        assert_eq!(url.tags, vec!["lang", "system"]);
        assert_eq!(url.meta.max_visits, Some(100));
        assert_eq!(url.redirect_rules.len(), 1);
        assert_eq!(
            url.redirect_rules[0].conditions[0].condition_type,
            RedirectConditionType::Language
        );
        assert_eq!(url.visits.len(), 1);
        assert_eq!(url.visits[0].location.as_ref().unwrap().country_code, "ES");
        assert_eq!(res.orphan_visits[0].orphan_type, OrphanVisitType::InvalidShortUrl);
    }

    #[test]
    fn imports_bitly_json_and_csv() {
        let bitly_json = r#"{
            "links": [
                {
                    "id": "bit.ly/3AbCd",
                    "long_url": "https://example.org/post",
                    "created_at": "2025-05-01T15:30:00+0000",
                    "tags": ["Marketing"],
                    "title": "Post"
                },
                {
                    "id": "go.acme.com/promo",
                    "long_url": "https://acme.com/promo",
                    "created_at": "2025-05-02T10:00:00Z",
                    "tags": []
                }
            ]
        }"#;

        let res = parse_import(&ImportSource::Bitly, bitly_json).unwrap();
        assert_eq!(res.shlink_urls.len(), 2);
        assert_eq!(res.shlink_urls[0].short_code, "3AbCd");
        assert_eq!(res.shlink_urls[0].domain, None);
        assert_eq!(res.shlink_urls[0].tags, vec!["marketing"]);
        assert_eq!(res.shlink_urls[1].short_code, "promo");
        assert_eq!(res.shlink_urls[1].domain.as_deref(), Some("go.acme.com"));

        let bitly_csv = "\
link,long_url,title,created_at,tags
https://bit.ly/xyz99,https://example.com/csv,CSV Title,2025-06-01T00:00:00Z,\"a,b\"
";
        let res_csv = parse_import(&ImportSource::Bitly, bitly_csv).unwrap();
        assert_eq!(res_csv.shlink_urls.len(), 1);
        assert_eq!(res_csv.shlink_urls[0].short_code, "xyz99");
        assert_eq!(res_csv.shlink_urls[0].domain, None);
    }

    #[test]
    fn imports_yourls_json_and_csv() {
        let yourls_json = r#"{
            "links": {
                "docs": {
                    "keyword": "docs",
                    "url": "https://docs.rs",
                    "title": "Docs.rs",
                    "timestamp": "2025-04-01 12:34:56"
                }
            }
        }"#;
        let res = parse_import(&ImportSource::Yourls, yourls_json).unwrap();
        assert_eq!(res.shlink_urls.len(), 1);
        assert_eq!(res.shlink_urls[0].short_code, "docs");
        assert_eq!(res.shlink_urls[0].long_url, "https://docs.rs");

        let yourls_csv = "\
keyword,url,title,timestamp
home,https://shlink.io,Shlink,1700000000
";
        let res_csv = parse_import(&ImportSource::Yourls, yourls_csv).unwrap();
        assert_eq!(res_csv.shlink_urls.len(), 1);
        assert_eq!(res_csv.shlink_urls[0].short_code, "home");
        assert_eq!(res_csv.shlink_urls[0].title.as_deref(), Some("Shlink"));
    }

    #[test]
    fn handles_utf8_bom_empty_inputs_empty_shlink_url_and_host_port_authority() {
        // 1. BOM + whitespace-only CSV returns empty ImportResult across CSV entrypoints
        assert_eq!(import_from_csv("\u{feff}   \n  ").unwrap(), ImportResult::default());
        assert_eq!(import_from_bitly_csv("\u{feff}\t\n").unwrap(), ImportResult::default());
        assert_eq!(import_from_yourls_csv("\u{feff} ").unwrap(), ImportResult::default());

        // 2. BOM-prefixed JSON & CSV work seamlessly via parse_import and direct entrypoints
        let bom_csv = "\u{feff}shortUrl,longUrl\nhttps://go.acme.com:8443/promo,https://acme.com\n";
        let csv_res = import_from_csv(bom_csv).unwrap();
        assert_eq!(csv_res.shlink_urls.len(), 1);
        assert_eq!(csv_res.shlink_urls[0].domain.as_deref(), Some("go.acme.com:8443"));
        assert_eq!(csv_res.shlink_urls[0].short_code, "promo");

        // 3. Bitly `{}` returns empty ImportResult; Bitly link with port preserves host:port
        let empty_bitly = import_from_bitly_json("\u{feff}{}").unwrap();
        assert_eq!(empty_bitly, ImportResult::default());
        let port_bitly = parse_import(
            &ImportSource::Bitly,
            "\u{feff}{\"links\":[{\"link\":\"https://go.acme.com:8443/promo\",\"long_url\":\"https://acme.com\"}]}",
        )
        .unwrap();
        assert_eq!(port_bitly.shlink_urls[0].domain.as_deref(), Some("go.acme.com:8443"));
        assert_eq!(port_bitly.shlink_urls[0].short_code, "promo");

        // 4. Shlink JSON skips entries with empty/whitespace longUrl
        let shlink_json = "\u{feff}{\"shortUrls\":[{\"shortCode\":\"skip\",\"longUrl\":\"   \"},{\"shortCode\":\"keep\",\"longUrl\":\"https://shlink.io\"}]}";
        let shlink_res = import_from_shlink_json(shlink_json).unwrap();
        assert_eq!(shlink_res.shlink_urls.len(), 1);
        assert_eq!(shlink_res.shlink_urls[0].short_code, "keep");
    }

    #[test]
    fn split_short_url_handles_schemeless_and_schemed_host_port_authorities() {
        assert_eq!(
            split_short_url_or_id("go.example.com:8443/bcsv", &["bit.ly"]),
            (Some("go.example.com:8443".to_string()), "bcsv".to_string())
        );
        assert_eq!(
            split_short_url_or_id("https://go.example.com:8443/bcsv", &["bit.ly"]),
            (Some("go.example.com:8443".to_string()), "bcsv".to_string())
        );

        let bitly_csv = "\
link,long_url
go.example.com:8443/bcsv,https://example.org/a
https://go.example.com:8443/bcsv2,https://example.org/b
";
        let res = import_from_bitly_csv(bitly_csv).unwrap();
        assert_eq!(res.shlink_urls.len(), 2);
        assert_eq!(res.shlink_urls[0].domain.as_deref(), Some("go.example.com:8443"));
        assert_eq!(res.shlink_urls[0].short_code, "bcsv");
        assert_eq!(res.shlink_urls[1].domain.as_deref(), Some("go.example.com:8443"));
        assert_eq!(res.shlink_urls[1].short_code, "bcsv2");
    }
}

#[test]
fn shlink_rest_envelope_and_invalid_conditions() {
    let parsed = import_from_shlink_json(
        r#"{"shortUrls":{"data":[{"shortCode":"x","longUrl":"https://example.org"}]}}"#,
    )
    .unwrap();
    assert_eq!(parsed.shlink_urls.len(), 1);
    assert!(import_from_shlink_json(r#"{"shortUrls":{"unexpected":[]}}"#).is_err());
    assert!(import_from_shlink_json(r#"[{"shortCode":"x","longUrl":"https://example.org","redirectRules":[{"longUrl":"https://example.org/alt","conditions":[{"type":"future"}]}]}]"#).is_err());
}
