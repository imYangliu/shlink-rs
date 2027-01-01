use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, FromRequest, FromRequestParts, Request};
use axum::http::HeaderMap;
use axum::http::header::HOST;
use axum::http::request::Parts;
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use shlink_core::serde_dates::{Tz, parse_in_timezone};
use shlink_core::{ApiKey, CoreError, ip_matches_groups};

use crate::error::RestError;

/// JSON body extractor returning `400 malformed-request-body` (`application/problem+json`)
/// on invalid JSON syntax or mismatched outer type.
#[derive(Debug, Clone)]
pub struct ShlinkJson<T>(pub T);

impl<S, T> FromRequest<S> for ShlinkJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = RestError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(req, state)
            .await
            .map_err(|_| RestError(CoreError::MalformedBody))?;
        if bytes.is_empty() {
            return Err(RestError(CoreError::MalformedBody));
        }
        let parsed =
            serde_json::from_slice::<T>(&bytes).map_err(|_| RestError(CoreError::MalformedBody))?;
        Ok(Self(parsed))
    }
}

/// JSON object body extractor returning `400 malformed-request-body` when body is not valid
/// JSON object, allowing handlers to emit `400 invalid-data` (`invalidElements`) for missing
/// or invalid fields.
#[derive(Debug, Clone)]
pub struct ShlinkJsonObject(pub Map<String, Value>);

impl<S> FromRequest<S> for ShlinkJsonObject
where
    S: Send + Sync,
{
    type Rejection = RestError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(req, state)
            .await
            .map_err(|_| RestError(CoreError::MalformedBody))?;
        if bytes.is_empty() {
            return Err(RestError(CoreError::MalformedBody));
        }
        let val: Value =
            serde_json::from_slice(&bytes).map_err(|_| RestError(CoreError::MalformedBody))?;
        match val {
            Value::Object(map) => Ok(Self(map)),
            _ => Err(RestError(CoreError::MalformedBody)),
        }
    }
}

/// Parsed raw query parameters supporting bracket arrays (`tags[]=a&tags[]=b` and `tags=a&tags=b`),
/// indexed arrays (`tags[0]=a`), and tolerant booleans (`?excludeBots`, `true`, `1`, `false`, `0`).
#[derive(Debug, Clone, Default)]
pub struct RawQuery {
    pairs: Vec<(String, String)>,
}

impl RawQuery {
    #[must_use]
    pub fn from_query_str(raw: &str) -> Self {
        let pairs = url::form_urlencoded::parse(raw.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        Self { pairs }
    }

    #[must_use]
    pub fn get_one(&self, key: &str) -> Option<&str> {
        self.pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    #[must_use]
    pub fn get_non_empty(&self, key: &str) -> Option<&str> {
        self.get_one(key).map(str::trim).filter(|v| !v.is_empty())
    }

    #[must_use]
    pub fn has_key(&self, key: &str) -> bool {
        self.pairs.iter().any(|(k, _)| k == key)
    }

    #[must_use]
    pub fn get_array(&self, key: &str) -> Vec<String> {
        let bracket_prefix = format!("{key}[");
        self.pairs
            .iter()
            .filter_map(|(k, v)| {
                if k == key || (k.starts_with(&bracket_prefix) && k.ends_with(']')) {
                    Some(v.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    #[must_use]
    pub fn get_bool_tolerant(&self, key: &str, default: bool) -> bool {
        match self.get_one(key) {
            None => default,
            Some(raw) => parse_bool_tolerant(raw),
        }
    }

    #[must_use]
    pub fn get_opt_bool_tolerant(&self, key: &str) -> Option<bool> {
        self.get_one(key).map(parse_bool_tolerant)
    }

    pub fn get_u64(&self, key: &str) -> Result<Option<u64>, String> {
        match self.get_non_empty(key) {
            None => Ok(None),
            Some(raw) => raw.parse::<u64>().map(Some).map_err(|e| format!("invalid {key}: {e}")),
        }
    }

    pub fn get_i64(&self, key: &str) -> Result<Option<i64>, String> {
        match self.get_non_empty(key) {
            None => Ok(None),
            Some(raw) => raw.parse::<i64>().map(Some).map_err(|e| format!("invalid {key}: {e}")),
        }
    }

    pub fn get_u32(&self, key: &str) -> Result<Option<u32>, String> {
        match self.get_non_empty(key) {
            None => Ok(None),
            Some(raw) => raw.parse::<u32>().map(Some).map_err(|e| format!("invalid {key}: {e}")),
        }
    }

    pub fn get_date(&self, key: &str, zone: Tz) -> Result<Option<DateTime<Utc>>, String> {
        match self.get_non_empty(key) {
            None => Ok(None),
            Some(raw) => parse_in_timezone(raw, zone)
                .map(Some)
                .ok_or_else(|| format!("invalid ISO-8601 date for {key}")),
        }
    }

    #[must_use]
    pub fn to_btreemap(&self) -> BTreeMap<String, Option<String>> {
        let mut map = BTreeMap::new();
        for (k, v) in &self.pairs {
            map.insert(k.clone(), Some(v.clone()));
        }
        map
    }
}

#[must_use]
pub fn parse_bool_tolerant(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "" | "true" | "1" | "yes" | "on")
}

/// Trait implemented by query types extractable via [`ShlinkQuery`].
pub trait FromShlinkQuery: Sized {
    fn from_raw_query(query: &RawQuery) -> Result<Self, CoreError>;
}

impl FromShlinkQuery for RawQuery {
    fn from_raw_query(query: &RawQuery) -> Result<Self, CoreError> {
        Ok(query.clone())
    }
}

/// Custom Axum query extractor supporting Shlink bracket arrays and tolerant boolean flags.
#[derive(Debug, Clone)]
pub struct ShlinkQuery<T = RawQuery>(pub T);

impl<S, T> FromRequestParts<S> for ShlinkQuery<T>
where
    S: Send + Sync,
    T: FromShlinkQuery + Send,
{
    type Rejection = RestError;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        let raw = RawQuery::from_query_str(parts.uri.query().unwrap_or(""));
        std::future::ready(T::from_raw_query(&raw).map(Self).map_err(RestError))
    }
}

/// Extractor for the authenticated [`ApiKey`] attached by `auth_middleware`.
#[derive(Debug, Clone)]
pub struct AuthenticatedApiKey(pub ApiKey);

impl<S> FromRequestParts<S> for AuthenticatedApiKey
where
    S: Send + Sync,
{
    type Rejection = RestError;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        std::future::ready(parts.extensions.get::<ApiKey>().cloned().map(Self).ok_or_else(|| {
            RestError(CoreError::MissingAuthenticationHeader {
                expected_headers: vec!["X-Api-Key".to_string()],
            })
        }))
    }
}

/// Extractor for optional peer IP from `ConnectInfo<SocketAddr>` in request extensions.
#[derive(Debug, Clone, Copy)]
pub struct OptionalPeerIp(pub Option<IpAddr>);

impl<S> FromRequestParts<S> for OptionalPeerIp
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        let peer_ip = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|ci| ci.0.ip());
        std::future::ready(Ok(Self(peer_ip)))
    }
}

/// Extract request authority (`host[:port]`) from `X-Forwarded-Host` / `Forwarded` / `Host` headers
/// (or fallback to `default_domain`).
#[must_use]
pub fn extract_request_authority(headers: &HeaderMap, default_domain: &str) -> String {
    if let Some(forwarded) = headers.get("forwarded").and_then(|v| v.to_str().ok())
        && let Some(host) = parse_forwarded_param(forwarded, "host")
    {
        return host;
    }

    if let Some(xfh) = headers.get("x-forwarded-host").and_then(|v| v.to_str().ok())
        && let Some(first) = xfh.split(',').next_back().map(str::trim).filter(|s| !s.is_empty())
    {
        return first.to_string();
    }

    if let Some(host) = headers.get(HOST).and_then(|v| v.to_str().ok()) {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    default_domain.to_string()
}

/// Extract client remote IP address, respecting `TRUSTED_PROXIES`.
#[must_use]
pub fn extract_client_ip(
    headers: &HeaderMap,
    peer_addr: Option<IpAddr>,
    trusted_proxies: &[String],
) -> Option<String> {
    let peer_ip = peer_addr.map(|ip| ip.to_string());
    if !trust_peer(peer_addr, trusted_proxies) {
        return peer_ip;
    }
    let hops = proxy_hops(trusted_proxies);
    for header in
        ["forwarded", "x-forwarded-for", "x-real-ip", "cf-connecting-ip", "true-client-ip"]
    {
        let Some(raw) = headers.get(header).and_then(|v| v.to_str().ok()) else { continue };
        let mut client = peer_ip.clone();
        for (index, entry) in raw.rsplit(',').enumerate() {
            if hops.map_or_else(
                || client.as_ref().is_none_or(|ip| !ip_matches_groups(ip, trusted_proxies)),
                |n| index >= n,
            ) {
                break;
            }
            let candidate = if header == "forwarded" {
                parse_forwarded_ip(entry)
            } else {
                clean_ip_candidate(entry)
            };
            if candidate.is_none() {
                break;
            }
            client = candidate;
        }
        return client;
    }
    peer_ip
}

/// Extract optional `ConnectInfo<SocketAddr>` from request parts without failing when absent (e.g. `oneshot`).
#[must_use]
pub fn peer_socket_addr(parts: &Parts) -> Option<SocketAddr> {
    parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|ci| ci.0)
}

fn parse_forwarded_param(header: &str, key: &str) -> Option<String> {
    let first_entry = header.split(',').next_back()?;
    for part in first_entry.split(';') {
        let (k, v) = part.trim().split_once('=')?;
        if k.trim().eq_ignore_ascii_case(key) {
            let unquoted = v.trim().trim_matches('"').trim();
            if !unquoted.is_empty() {
                return Some(unquoted.to_string());
            }
        }
    }
    None
}

fn parse_forwarded_ip(header: &str) -> Option<String> {
    let raw = parse_forwarded_param(header, "for")?;
    clean_ip_candidate(&raw)
}

fn clean_ip_candidate(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("unknown") {
        return None;
    }

    // Handle `[ipv6]:port` or `[ipv6]`
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((inside, _)) = rest.split_once(']')
    {
        return IpAddr::from_str(inside).ok().map(|ip| ip.to_string());
    }

    if let Ok(ip) = IpAddr::from_str(trimmed) {
        return Some(ip.to_string());
    }

    // Handle `ipv4:port`
    if let Ok(sock) = SocketAddr::from_str(trimmed) {
        return Some(sock.ip().to_string());
    }

    None
}

/// Normalize a domain query parameter using `DropDefaultDomainFromRequest` rules:
/// if the provided domain matches `default_domain`, treat it as `None` (default domain).
#[must_use]
pub fn drop_default_domain(domain: Option<String>, default_domain: &str) -> Option<String> {
    domain.and_then(|d| {
        let trimmed = d.trim();
        if trimmed.is_empty() || (!default_domain.is_empty() && trimmed == default_domain) {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Build the full `visitedUrl` string from request headers + URI path + query.
#[must_use]
pub fn build_visited_url(
    headers: &HeaderMap,
    is_https_enabled: bool,
    default_domain: &str,
    path_and_query: &str,
) -> String {
    let scheme = if is_https_enabled
        || headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|p| p.eq_ignore_ascii_case("https"))
    {
        "https"
    } else {
        "http"
    };
    let authority = extract_request_authority(headers, default_domain);
    let clean_path = if path_and_query.starts_with('/') {
        path_and_query.to_string()
    } else {
        format!("/{path_and_query}")
    };
    if authority.is_empty() {
        format!("{scheme}:{clean_path}")
    } else {
        format!("{scheme}://{authority}{clean_path}")
    }
}

fn proxy_hops(trusted: &[String]) -> Option<usize> {
    if let [n] = trusted { n.parse().ok() } else { None }
}

#[must_use]
pub fn trust_peer(peer: Option<IpAddr>, trusted: &[String]) -> bool {
    peer.is_some_and(|ip| {
        proxy_hops(trusted).map_or_else(|| ip_matches_groups(&ip.to_string(), trusted), |n| n > 0)
    })
}
