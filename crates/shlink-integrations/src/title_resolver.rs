use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use reqwest::Client;
use reqwest::redirect::Policy;
use shlink_core::short_url::crop_title;
use tracing::debug;

use crate::error::{IntegrationError, IntegrationResult};

pub const MAX_REDIRECTS: usize = 15;
pub const CHROME_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/121.0.0.0 Safari/537.36";
const REQUEST_TIMEOUT_SECS: u64 = 3;
const MAX_HTML_SCAN_BYTES: usize = 256 * 1024;

static TITLE_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").expect("valid title regex"));

/// Async HTML `<title>` resolver mirroring Shlink's `ShortUrlTitleResolutionHelper`.
#[derive(Debug, Clone)]
pub struct TitleResolver {
    #[cfg(test)]
    local_fixture: Option<std::net::SocketAddr>,
}

impl TitleResolver {
    pub fn new() -> IntegrationResult<Self> {
        Ok(Self {
            #[cfg(test)]
            local_fixture: None,
        })
    }

    /// Refresh only machine-generated or absent titles on a changed destination.
    pub async fn refresh_edition(
        &self,
        edit: &mut shlink_core::ShortUrlEdition,
        old_url: &str,
        manual_title: bool,
    ) {
        if !manual_title
            && !edit.title.is_provided()
            && let Some(url) = edit.long_url.as_deref()
            && url != old_url
            && let Some(title) = self.resolve_title(url).await
        {
            edit.title = shlink_core::TriState::Value(title);
            edit.title_was_auto_resolved = true;
        }
    }

    async fn fetch(&self, raw: &str) -> IntegrationResult<reqwest::Response> {
        let denied = || IntegrationError::Http("Title destination unavailable".into());
        let mut url = reqwest::Url::parse(raw).map_err(|_| denied())?;
        for _ in 0..=MAX_REDIRECTS {
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(denied());
            }
            let host = url.host_str().ok_or_else(denied)?.trim_matches(['[', ']']);
            let addr =
                tokio::net::lookup_host((host, url.port_or_known_default().ok_or_else(denied)?))
                    .await
                    .map_err(|_| denied())?
                    .next()
                    .ok_or_else(denied)?;
            if !public_ip(addr.ip()) {
                #[cfg(test)]
                if self.local_fixture != Some(addr) {
                    return Err(denied());
                }
                #[cfg(not(test))]
                return Err(denied());
            }
            let response = Client::builder()
                .no_proxy()
                .resolve(host, addr)
                .redirect(Policy::none())
                .user_agent(CHROME_USER_AGENT)
                .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
                .build()
                .map_err(|_| denied())?
                .get(url.clone())
                .send()
                .await
                .map_err(|_| denied())?;
            if !response.status().is_redirection() {
                return Ok(response);
            }
            url = url
                .join(
                    response
                        .headers()
                        .get("location")
                        .and_then(|h| h.to_str().ok())
                        .ok_or_else(denied)?,
                )
                .map_err(|_| denied())?;
        }
        Err(denied())
    }

    /// Resolve the HTML `<title>` for `url`, returning `None` if unavailable, non-HTML,
    /// or on any network/timeout error (logged at debug level).
    pub async fn resolve_title(&self, url: &str) -> Option<String> {
        match self.try_resolve_title(url).await {
            Ok(title) => title,
            Err(err) => {
                debug!("Failed auto-resolving title: {err}");
                None
            }
        }
    }

    /// Resolve the HTML `<title>` for `url`, surfacing network/HTTP errors to callers that want them.
    pub async fn try_resolve_title(&self, url: &str) -> IntegrationResult<Option<String>> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let mut response =
            tokio::time::timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS), self.fetch(trimmed))
                .await
                .map_err(|_| IntegrationError::Http("title fetch timeout".into()))??;
        if !response.status().is_success() {
            return Ok(None);
        }

        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if !content_type.starts_with("text/html") {
            return Ok(None);
        }

        let mut buf = Vec::new();
        while buf.len() < MAX_HTML_SCAN_BYTES {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    let remaining = MAX_HTML_SCAN_BYTES - buf.len();
                    let take = chunk.len().min(remaining);
                    buf.extend_from_slice(&chunk[..take]);
                    let lossy = String::from_utf8_lossy(&buf);
                    if lossy.to_ascii_lowercase().contains("</title>") {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    return Err(IntegrationError::Http(format!(
                        "error reading HTML body for '{trimmed}': {e}"
                    )));
                }
            }
        }

        let html = String::from_utf8_lossy(&buf);
        Ok(extract_and_clean_title(&html))
    }
}

/// Extract `<title>...</title>`, decode HTML entities, trim, and safely crop to 512 UTF-8 chars.
#[must_use]
pub fn extract_and_clean_title(html: &str) -> Option<String> {
    let caps = TITLE_REGEX.captures(html)?;
    let raw_inner = caps.get(1)?.as_str();
    let decoded = html_escape::decode_html_entities(raw_inner);
    crop_title(decoded.as_ref())
}

fn public_ip(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v) => !matches!(
            v.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0 | 168, ..]
                | [192, 88, 99, _]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        std::net::IpAddr::V6(v) => {
            matches!(v.segments()[0], 0x2000..=0x3fff)
                && !matches!(v.segments(), [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002 | 0x3fff, ..])
        }
    }
}

#[test]
fn title_network_policy() {
    for ip in ["127.0.0.1", "169.254.169.254", "::1", "::ffff:10.0.0.1", "fd00::1", "192.168.1.2"] {
        assert!(!public_ip(ip.parse().unwrap()));
    }
    assert!(public_ip("8.8.8.8".parse().unwrap()));
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::header::{CONTENT_TYPE, USER_AGENT};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{Html, IntoResponse, Redirect};
    use axum::routing::get;
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn resolves_html_title_decodes_entities_crops_and_follows_redirects() {
        let long_suffix = "🚀".repeat(600);
        let app = Router::new()
            .route("/start", get(|| async { Redirect::temporary("/target") }))
            .route(
                "/target",
                get(|headers: HeaderMap| async move {
                    let ua = headers
                        .get(USER_AGENT)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert_eq!(ua, CHROME_USER_AGENT);
                    Html(
                        "<html><head><TITLE>\n  Rust &amp; Shlink &mdash; Fast! \n</TITLE></head><body>Hi</body></html>",
                    )
                }),
            )
            .route(
                "/long",
                get(move || {
                    let body = format!("<html><head><title>{long_suffix}</title></head></html>");
                    async move { Html(body) }
                }),
            )
            .route(
                "/json",
                get(|| async {
                    ([(CONTENT_TYPE, "application/json")], r#"{"title":"ignored"}"#).into_response()
                }),
            )
            .route("/notfound", get(|| async { StatusCode::NOT_FOUND }));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let resolver = TitleResolver { local_fixture: Some(addr) };

        let title = resolver.resolve_title(&format!("http://{addr}/start")).await.unwrap();
        assert_eq!(title, "Rust & Shlink — Fast!");

        let mut edit = shlink_core::ShortUrlEdition {
            long_url: Some(format!("http://{addr}/start")),
            ..Default::default()
        };
        resolver.refresh_edition(&mut edit, "https://old.example", true).await;
        assert!(!edit.title.is_provided());
        resolver.refresh_edition(&mut edit, "https://old.example", false).await;
        assert_eq!(edit.title, shlink_core::TriState::Value(title));
        assert!(edit.title_was_auto_resolved);
        edit.title = shlink_core::TriState::Null;
        resolver.refresh_edition(&mut edit, "https://old.example", false).await;
        assert_eq!(edit.title, shlink_core::TriState::Null);

        let long_title = resolver.resolve_title(&format!("http://{addr}/long")).await.unwrap();
        assert_eq!(long_title.chars().count(), 512);

        assert_eq!(resolver.resolve_title(&format!("http://{addr}/json")).await, None);
        assert_eq!(resolver.resolve_title(&format!("http://{addr}/notfound")).await, None);
    }
}
