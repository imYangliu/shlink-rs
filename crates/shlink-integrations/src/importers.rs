use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::Value;
use shlink_core::importer::{
    ImportResult, ImportSource, ImportedDomainRedirects, ImportedOrphanVisit,
    ImportedRedirectCondition, ImportedRedirectRule, ImportedShortUrl, ImportedShortUrlMeta,
    ImportedVisit,
};
use shlink_core::redirect_rule::RedirectConditionType;
use shlink_core::serde_dates::{Tz, parse_in_timezone};
use shlink_core::tag::normalize_tags;
use shlink_core::visit::{OrphanVisitType, VisitLocationDto};
use url::Url;

use crate::error::{IntegrationError, IntegrationResult};

fn clean_import_input(raw: &str) -> &str {
    raw.trim_start_matches('\u{feff}').trim()
}

/// Parse raw text/JSON/CSV import payload for the given `ImportSource`.
pub fn parse_import(source: &ImportSource, raw: &str) -> IntegrationResult<ImportResult> {
    parse_import_in_zone(source, raw, Tz::UTC)
}

/// Apply the configured server timezone to offset-free dates in imported data.
pub fn parse_import_in_zone(
    source: &ImportSource,
    raw: &str,
    zone: Tz,
) -> IntegrationResult<ImportResult> {
    let trimmed = clean_import_input(raw);
    if trimmed.is_empty() {
        return Ok(ImportResult::default());
    }

    match source {
        ImportSource::Csv => import_from_csv_in_zone(trimmed, zone),
        ImportSource::Shlink => import_from_shlink_json_in_zone(trimmed, zone),
        ImportSource::Bitly => {
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                import_from_bitly_json_in_zone(trimmed, zone)
            } else {
                import_from_bitly_csv_in_zone(trimmed, zone)
            }
        }
        ImportSource::Yourls => {
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                import_from_yourls_json_in_zone(trimmed, zone)
            } else {
                import_from_yourls_csv_in_zone(trimmed, zone)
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

    fn parse_record(&self, record: &csv::StringRecord, zone: Tz) -> Option<ImportedShortUrl> {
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
            .and_then(|v| parse_flexible_datetime(v, zone))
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
                    .and_then(|v| parse_flexible_datetime(v, zone)),
                valid_until: self
                    .valid_until
                    .and_then(|i| record.get(i))
                    .and_then(|v| parse_flexible_datetime(v, zone)),
                max_visits: self
                    .max_visits
                    .and_then(|i| record.get(i))
                    .and_then(|s| s.trim().parse::<u64>().ok()),
            },
            visits: Vec::new(),
            redirect_rules: Vec::new(),
            crawlable: false,
            forward_query: true,
        })
    }
}

/// Parse a generic CSV export (`longUrl`, `shortCode`, `tags`, `domain`, `title`, `createdAt`, etc.)
/// using flexible case- and separator-insensitive header matching.
pub fn import_from_csv(data: &str) -> IntegrationResult<ImportResult> {
    import_from_csv_in_zone(data, Tz::UTC)
}

fn import_from_csv_in_zone(data: &str, zone: Tz) -> IntegrationResult<ImportResult> {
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
        if let Some(url) = cols.parse_record(&record, zone) {
            urls.push(url);
        }
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new(), domains: Vec::new() })
}

/// Parse an official Shlink JSON export (short URLs, tags, redirect rules, visits, orphan visits, and domain redirects).
pub fn import_from_shlink_json(data: &str) -> IntegrationResult<ImportResult> {
    import_from_shlink_json_in_zone(data, Tz::UTC)
}

fn import_from_shlink_json_in_zone(data: &str, zone: Tz) -> IntegrationResult<ImportResult> {
    let cleaned = clean_import_input(data);
    if cleaned.is_empty() {
        return Ok(ImportResult::default());
    }

    let root: Value = serde_json::from_str(cleaned)
        .map_err(|e| IntegrationError::Importer(format!("invalid Shlink JSON: {e}")))?;

    let (raw_urls, raw_orphans, raw_domains) = match root {
        Value::Array(arr) => (arr, Vec::new(), Vec::new()),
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
            let domains = obj.remove("domains");
            if links.is_none() && visits.is_none() && domains.is_none() {
                return Err(IntegrationError::Importer("Unrecognized Shlink export".into()));
            }
            let urls = links.map(extract).transpose()?.unwrap_or_default();
            let orphans = visits.map(extract).transpose()?.unwrap_or_default();
            let doms = domains.map(extract).transpose()?.unwrap_or_default();
            (urls, orphans, doms)
        }
        _ => {
            return Err(IntegrationError::Importer(
                "Shlink JSON must be an object or array".to_string(),
            ));
        }
    };

    let mut shlink_urls = Vec::with_capacity(raw_urls.len());
    for item in raw_urls {
        if let Some(url) = parse_shlink_url_item(item, zone)? {
            shlink_urls.push(url);
        }
    }
    let orphan_visits = raw_orphans
        .into_iter()
        .map(|v| parse_shlink_orphan_item(v, zone))
        .collect::<IntegrationResult<Vec<_>>>()?;
    let domains = raw_domains.iter().filter_map(parse_shlink_domain_item).collect::<Vec<_>>();

    Ok(ImportResult { shlink_urls, orphan_visits, domains })
}

fn parse_shlink_url_item(item: Value, zone: Tz) -> IntegrationResult<Option<ImportedShortUrl>> {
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
        .and_then(|v| parse_flexible_datetime(v, zone))
        .unwrap_or_else(Utc::now);

    let meta_obj = parsed.meta.unwrap_or_default();
    let valid_since = meta_obj
        .valid_since
        .as_deref()
        .or(parsed.valid_since.as_deref())
        .and_then(|v| parse_flexible_datetime(v, zone));
    let valid_until = meta_obj
        .valid_until
        .as_deref()
        .or(parsed.valid_until.as_deref())
        .and_then(|v| parse_flexible_datetime(v, zone));
    let max_visits = meta_obj.max_visits.or(parsed.max_visits);

    if parsed
        .visits
        .iter()
        .any(|v| v.date.as_deref().and_then(|v| parse_flexible_datetime(v, zone)).is_none())
    {
        return Err(IntegrationError::Importer("Imported visits require a valid date".into()));
    }
    let visits = parsed
        .visits
        .into_iter()
        .map(|v| ImportedVisit {
            referer: v.referer.unwrap_or_default(),
            user_agent: v.user_agent.unwrap_or_default(),
            date: v
                .date
                .as_deref()
                .and_then(|v| parse_flexible_datetime(v, zone))
                .unwrap_or_else(Utc::now),
            location: v.visit_location.or(v.location).map(Into::into),
            potential_bot: v.potential_bot,
            visited_url: v.visited_url,
            redirect_url: v.redirect_url,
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
        crawlable: parsed.crawlable,
        forward_query: parsed.forward_query.unwrap_or(true),
    }))
}

fn parse_shlink_orphan_item(item: Value, zone: Tz) -> IntegrationResult<ImportedOrphanVisit> {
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
        date: parsed.date.as_deref().and_then(|v| parse_flexible_datetime(v, zone)).ok_or_else(
            || IntegrationError::Importer("Imported orphan visits require a valid date".into()),
        )?,
        location: parsed.visit_location.or(parsed.location).map(Into::into),
        visited_url: parsed.visited_url,
        orphan_type,
        potential_bot: parsed.potential_bot,
        redirect_url: parsed.redirect_url,
    })
}

fn parse_shlink_domain_item(item: &Value) -> Option<ImportedDomainRedirects> {
    let obj = item.as_object()?;
    let domain = obj.get("domain")?.as_str()?.trim().to_string();
    if domain.is_empty() {
        return None;
    }
    let redirects = obj.get("redirects").and_then(Value::as_object);
    let pick = |key: &str| -> Option<String> {
        redirects
            .and_then(|r| r.get(key))
            .or_else(|| obj.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let base_url_redirect = pick("baseUrlRedirect");
    let regular_404_redirect = pick("regular404Redirect");
    let invalid_short_url_redirect = pick("invalidShortUrlRedirect");
    if base_url_redirect.is_none()
        && regular_404_redirect.is_none()
        && invalid_short_url_redirect.is_none()
    {
        return None;
    }
    Some(ImportedDomainRedirects {
        domain,
        base_url_redirect,
        regular_404_redirect,
        invalid_short_url_redirect,
    })
}

/// Parse a Bitly JSON export (`{ "links": [...] }` or `[...]`).
pub fn import_from_bitly_json(data: &str) -> IntegrationResult<ImportResult> {
    import_from_bitly_json_in_zone(data, Tz::UTC)
}

fn import_from_bitly_json_in_zone(data: &str, zone: Tz) -> IntegrationResult<ImportResult> {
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

        let created_at = parsed
            .created_at
            .as_deref()
            .and_then(|v| parse_flexible_datetime(v, zone))
            .unwrap_or_else(Utc::now);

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
            crawlable: false,
            forward_query: true,
        });
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new(), domains: Vec::new() })
}

/// Parse a Bitly CSV export (`link`/`bitlink`, `long_url`/`url`, `title`, `created_at`/`created`, `tags`).
pub fn import_from_bitly_csv(data: &str) -> IntegrationResult<ImportResult> {
    import_from_bitly_csv_in_zone(data, Tz::UTC)
}

fn import_from_bitly_csv_in_zone(data: &str, zone: Tz) -> IntegrationResult<ImportResult> {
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
            .and_then(|v| parse_flexible_datetime(v, zone))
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
            crawlable: false,
            forward_query: true,
        });
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new(), domains: Vec::new() })
}

/// Parse a Yourls JSON export (supports array of link objects, `{ "links": [...] }`, or
/// `{ "links": { "<keyword>": { ... } } }` / top-level keyword map).
pub fn import_from_yourls_json(data: &str) -> IntegrationResult<ImportResult> {
    import_from_yourls_json_in_zone(data, Tz::UTC)
}

fn import_from_yourls_json_in_zone(data: &str, zone: Tz) -> IntegrationResult<ImportResult> {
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
            .and_then(|v| parse_flexible_datetime(v, zone))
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
            crawlable: false,
            forward_query: true,
        });
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new(), domains: Vec::new() })
}

/// Parse a Yourls CSV export (`keyword`, `url`, `title`, `timestamp`, ...).
pub fn import_from_yourls_csv(data: &str) -> IntegrationResult<ImportResult> {
    import_from_yourls_csv_in_zone(data, Tz::UTC)
}

fn import_from_yourls_csv_in_zone(data: &str, zone: Tz) -> IntegrationResult<ImportResult> {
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
            .and_then(|v| parse_flexible_datetime(v, zone))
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
            crawlable: false,
            forward_query: true,
        });
    }

    Ok(ImportResult { shlink_urls: urls, orphan_visits: Vec::new(), domains: Vec::new() })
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

fn parse_flexible_datetime(raw: &str, zone: Tz) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(dt) = parse_in_timezone(trimmed, zone) {
        return Some(dt);
    }

    // Bitly uses `%Y-%m-%dT%H:%M:%S%z` without colon (`+0000`).
    for fmt in ["%Y-%m-%dT%H:%M:%S%z", "%Y-%m-%d %H:%M:%S%z", "%Y-%m-%dT%H:%M:%S%.f%z"] {
        if let Ok(dt) = DateTime::parse_from_str(trimmed, fmt) {
            return Some(dt.with_timezone(&Utc));
        }
    }

    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y/%m/%d %H:%M:%S") {
        return zone.from_local_datetime(&ndt).single().map(|dt| dt.to_utc());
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
    #[serde(default)]
    crawlable: bool,
    forward_query: Option<bool>,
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
    potential_bot: Option<bool>,
    visited_url: Option<String>,
    redirect_url: Option<String>,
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
    potential_bot: Option<bool>,
    redirect_url: Option<String>,
}

/// Short URL entry returned by [`ShlinkRestImportClient::fetch_short_urls_page`].
#[derive(Debug, Clone, PartialEq)]
pub struct LiveShlinkShortUrl {
    pub short_url: ImportedShortUrl,
    pub has_redirect_rules: Option<bool>,
    pub expected_visits: Option<u64>,
}

/// Streaming REST API client for migrating directly from a live Shlink v3/v4/v5 server.
#[derive(Debug, Clone)]
pub struct ShlinkRestImportClient {
    zone: Tz,
    base_url: String,
    api_key: String,
    client: reqwest::Client,
}

impl ShlinkRestImportClient {
    #[must_use]
    pub const fn with_timezone(mut self, zone: Tz) -> Self {
        self.zone = zone;
        self
    }

    /// Create a new client targeting a Shlink base URL (e.g. `https://s.example.com`).
    pub fn new(base_url: &str, api_key: &str) -> IntegrationResult<Self> {
        let mut trimmed = base_url.trim().trim_end_matches('/').to_string();
        for suffix in ["/rest/v3", "/rest/v2", "/rest/v1", "/rest"] {
            if let Some(stripped) = trimmed.strip_suffix(suffix) {
                trimmed = stripped.trim_end_matches('/').to_string();
                break;
            }
        }
        if trimmed.is_empty() {
            return Err(IntegrationError::Importer("Shlink server URL cannot be empty".into()));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| IntegrationError::Http(format!("failed to build HTTP client: {e}")))?;

        Ok(Self { zone: Tz::UTC, base_url: trimmed, api_key: api_key.trim().to_string(), client })
    }

    fn build_url(
        &self,
        path_segments: &[&str],
        query: &[(&str, String)],
    ) -> IntegrationResult<Url> {
        let mut url = Url::parse(&self.base_url).map_err(|e| {
            IntegrationError::Importer(format!("invalid Shlink base URL '{}': {e}", self.base_url))
        })?;
        {
            let mut segs = url.path_segments_mut().map_err(|()| {
                IntegrationError::Importer(format!(
                    "Shlink base URL '{}' cannot be a base URL",
                    self.base_url
                ))
            })?;
            segs.pop_if_empty();
            for seg in path_segments {
                segs.push(seg);
            }
        }
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                pairs.append_pair(k, v);
            }
        }
        Ok(url)
    }

    fn short_url_segments<'a>(short_code: &'a str, suffix: &'a str) -> Vec<&'a str> {
        let mut segs = vec!["rest", "v3", "short-urls"];
        for part in short_code.trim_matches('/').split('/') {
            if !part.is_empty() {
                segs.push(part);
            }
        }
        segs.push(suffix);
        segs
    }

    async fn get_json(&self, url: Url) -> IntegrationResult<reqwest::Response> {
        self.client
            .get(url)
            .header("X-Api-Key", &self.api_key)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| IntegrationError::Importer(format!("Shlink API request failed: {e}")))
    }

    async fn get_json_value(&self, url: Url) -> IntegrationResult<Value> {
        let resp = self.get_json(url.clone()).await?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| IntegrationError::Importer(format!("failed reading API response: {e}")))?;
        if !status.is_success() {
            return Err(IntegrationError::Importer(format!(
                "Shlink API '{url}' returned status {status}: {body}"
            )));
        }
        serde_json::from_str(&body)
            .map_err(|e| IntegrationError::Importer(format!("invalid JSON from '{url}': {e}")))
    }

    /// Check whether the configured URL responds as a Shlink REST v3 API.
    pub async fn probe_is_shlink_api(&self) -> bool {
        let Ok(url) = self.build_url(
            &["rest", "v3", "short-urls"],
            &[("page", "1".to_string()), ("itemsPerPage", "1".to_string())],
        ) else {
            return false;
        };
        let Ok(resp) = self.get_json(url).await else {
            return false;
        };
        if !resp.status().is_success() {
            return false;
        }
        let Ok(val) = resp.json::<Value>().await else {
            return false;
        };
        val.get("shortUrls").is_some()
    }

    /// Fetch configured not-found redirects for all domains from `GET /rest/v3/domains`.
    pub async fn fetch_domains(&self) -> IntegrationResult<Vec<ImportedDomainRedirects>> {
        let url = self.build_url(&["rest", "v3", "domains"], &[])?;
        let val = self.get_json_value(url).await?;
        let Some(arr) = val.get("domains").and_then(|d| d.get("data")).and_then(Value::as_array)
        else {
            return Ok(Vec::new());
        };
        Ok(arr.iter().filter_map(parse_shlink_domain_item).collect())
    }

    /// Fetch a page of short URLs ordered oldest-first from `GET /rest/v3/short-urls`.
    pub async fn fetch_short_urls_page(
        &self,
        page: u64,
        items_per_page: u64,
    ) -> IntegrationResult<(Vec<LiveShlinkShortUrl>, u64)> {
        let url = self.build_url(
            &["rest", "v3", "short-urls"],
            &[
                ("page", page.to_string()),
                ("itemsPerPage", items_per_page.to_string()),
                ("orderBy", "dateCreated-ASC".to_string()),
            ],
        )?;
        let val = self.get_json_value(url).await?;
        let container = val.get("shortUrls").ok_or_else(|| {
            IntegrationError::Importer("missing 'shortUrls' envelope in API response".into())
        })?;
        let pages_count = container
            .get("pagination")
            .and_then(|p| p.get("pagesCount"))
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        let data = container.get("data").and_then(Value::as_array).ok_or_else(|| {
            IntegrationError::Importer("missing 'shortUrls.data' array in API response".into())
        })?;

        let mut items = Vec::with_capacity(data.len());
        for entry in data {
            let has_redirect_rules = entry.get("hasRedirectRules").and_then(Value::as_bool);
            let expected_visits = entry
                .get("visitsSummary")
                .and_then(|s| s.get("total"))
                .and_then(Value::as_u64)
                .or_else(|| entry.get("visitsCount").and_then(Value::as_u64));
            if let Some(short_url) = parse_shlink_url_item(entry.clone(), self.zone)? {
                items.push(LiveShlinkShortUrl { short_url, has_redirect_rules, expected_visits });
            }
        }

        Ok((items, pages_count))
    }

    /// Fetch conditional redirect rules for a short URL. Returns empty on `404`/`501`.
    pub async fn fetch_redirect_rules(
        &self,
        short_code: &str,
        domain: Option<&str>,
    ) -> IntegrationResult<Vec<ImportedRedirectRule>> {
        Ok(self.fetch_available_rules(short_code, domain).await?.unwrap_or_default())
    }

    /// Older servers may have no rules endpoint. An unavailable snapshot must not clear local rules.
    pub async fn fetch_available_rules(
        &self,
        short_code: &str,
        domain: Option<&str>,
    ) -> IntegrationResult<Option<Vec<ImportedRedirectRule>>> {
        let segs = Self::short_url_segments(short_code, "redirect-rules");
        let query = domain
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(|d| vec![("domain", d.to_string())])
            .unwrap_or_default();
        let url = self.build_url(&segs, &query)?;
        let resp = self.get_json(url.clone()).await?;
        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND
            || status == reqwest::StatusCode::NOT_IMPLEMENTED
        {
            return Ok(None);
        }
        let body = resp.text().await.map_err(|e| {
            IntegrationError::Importer(format!("failed reading rules response: {e}"))
        })?;
        if !status.is_success() {
            return Err(IntegrationError::Importer(format!(
                "Shlink API '{url}' returned status {status}: {body}"
            )));
        }
        let val: Value = serde_json::from_str(&body)
            .map_err(|e| IntegrationError::Importer(format!("invalid rules JSON: {e}")))?;
        let Some(raw_rules) = val.get("redirectRules").and_then(Value::as_array) else {
            return Ok(None);
        };
        let mut parsed_rules = Vec::with_capacity(raw_rules.len());
        for raw in raw_rules {
            let rule: ShlinkJsonRule = serde_json::from_value(raw.clone())
                .map_err(|e| IntegrationError::Importer(format!("invalid redirect rule: {e}")))?;
            let mut conditions = Vec::with_capacity(rule.conditions.len());
            for c in rule.conditions {
                let ct =
                    RedirectConditionType::from_str_opt(&c.condition_type).ok_or_else(|| {
                        IntegrationError::Importer(format!(
                            "Invalid redirect condition '{}'",
                            c.condition_type
                        ))
                    })?;
                conditions.push(ImportedRedirectCondition {
                    condition_type: ct,
                    match_key: c.match_key,
                    match_value: c.match_value,
                });
            }
            if !conditions.is_empty() {
                parsed_rules.push(ImportedRedirectRule { long_url: rule.long_url, conditions });
            }
        }
        Ok(Some(parsed_rules))
    }

    /// Fetch a page of visits for a short URL from `GET /rest/v3/short-urls/{code}/visits`.
    pub async fn fetch_short_url_visits_page(
        &self,
        short_code: &str,
        domain: Option<&str>,
        page: u64,
        items_per_page: u64,
    ) -> IntegrationResult<(Vec<ImportedVisit>, u64)> {
        let segs = Self::short_url_segments(short_code, "visits");
        let mut query =
            vec![("page", page.to_string()), ("itemsPerPage", items_per_page.to_string())];
        if let Some(d) = domain.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("domain", d.to_string()));
        }
        let url = self.build_url(&segs, &query)?;
        let val = self.get_json_value(url).await?;
        let container = val.get("visits").ok_or_else(|| {
            IntegrationError::Importer("missing 'visits' envelope in API response".into())
        })?;
        let pages_count = container
            .get("pagination")
            .and_then(|p| p.get("pagesCount"))
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        let data = container.get("data").and_then(Value::as_array).ok_or_else(|| {
            IntegrationError::Importer("missing 'visits.data' array in API response".into())
        })?;
        let mut visits = Vec::with_capacity(data.len());
        for entry in data {
            let v: ShlinkJsonVisit = serde_json::from_value(entry.clone())
                .map_err(|e| IntegrationError::Importer(format!("invalid visit item: {e}")))?;
            let visited_at =
                v.date.as_deref().and_then(|v| parse_flexible_datetime(v, self.zone)).ok_or_else(
                    || IntegrationError::Importer("Imported visits require a valid date".into()),
                )?;
            visits.push(ImportedVisit {
                referer: v.referer.unwrap_or_default(),
                user_agent: v.user_agent.unwrap_or_default(),
                date: visited_at,
                location: v.visit_location.or(v.location).map(Into::into),
                potential_bot: v.potential_bot,
                visited_url: v.visited_url,
                redirect_url: v.redirect_url,
            });
        }
        Ok((visits, pages_count))
    }

    /// Fetch a page of orphan visits from `GET /rest/v3/visits/orphan`.
    pub async fn fetch_orphan_visits_page(
        &self,
        page: u64,
        items_per_page: u64,
    ) -> IntegrationResult<(Vec<ImportedOrphanVisit>, u64)> {
        let url = self.build_url(
            &["rest", "v3", "visits", "orphan"],
            &[("page", page.to_string()), ("itemsPerPage", items_per_page.to_string())],
        )?;
        let val = self.get_json_value(url).await?;
        let container = val.get("visits").ok_or_else(|| {
            IntegrationError::Importer("missing 'visits' envelope in orphan API response".into())
        })?;
        let pages_count = container
            .get("pagination")
            .and_then(|p| p.get("pagesCount"))
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        let data = container.get("data").and_then(Value::as_array).ok_or_else(|| {
            IntegrationError::Importer("missing 'visits.data' array in orphan API response".into())
        })?;
        let mut visits = Vec::with_capacity(data.len());
        for entry in data {
            visits.push(parse_shlink_orphan_item(entry.clone(), self.zone)?);
        }
        Ok((visits, pages_count))
    }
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
    fn imports_offset_free_dates_in_configured_zone() {
        let parsed=parse_import_in_zone(&ImportSource::Shlink,r#"[{"shortCode":"x","longUrl":"https://example.org","dateCreated":"2027-01-01","validSince":"2027-01-01T00:00:00Z"}]"#,"Asia/Shanghai".parse().unwrap()).unwrap();
        let link = &parsed.shlink_urls[0];
        assert_eq!(link.created_at.to_rfc3339(), "2026-12-31T16:00:00+00:00");
        assert_eq!(link.meta.valid_since.unwrap().to_rfc3339(), "2027-01-01T00:00:00+00:00");
    }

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
