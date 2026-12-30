use serde::{Deserialize, Serialize};
use url::Url;

/// Special authority value used in REST query params to refer to the default domain (`domain_id IS NULL`).
pub const DEFAULT_AUTHORITY: &str = "DEFAULT";

pub const DOMAIN_PLACEHOLDER: &str = "{DOMAIN}";
pub const ORIGINAL_PATH_PLACEHOLDER: &str = "{ORIGINAL_PATH}";

/// Not-found redirect configuration matching Shlink's `NotFoundRedirects.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotFoundRedirects {
    pub base_url_redirect: Option<String>,
    pub regular_404_redirect: Option<String>,
    pub invalid_short_url_redirect: Option<String>,
}

impl NotFoundRedirects {
    #[must_use]
    pub const fn new(
        base_url_redirect: Option<String>,
        regular_404_redirect: Option<String>,
        invalid_short_url_redirect: Option<String>,
    ) -> Self {
        Self { base_url_redirect, regular_404_redirect, invalid_short_url_redirect }
    }

    #[must_use]
    pub fn get_for_type(&self, not_found_type: NotFoundType) -> Option<&str> {
        match not_found_type {
            NotFoundType::BaseUrl => self.base_url_redirect.as_deref(),
            NotFoundType::Regular404 => self.regular_404_redirect.as_deref(),
            NotFoundType::InvalidShortUrl => self.invalid_short_url_redirect.as_deref(),
        }
    }
}

/// Domain entry returned by `GET /rest/v{v}/domains`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainItem {
    pub domain: String,
    pub is_default: bool,
    pub redirects: NotFoundRedirects,
}

/// Persisted domain entity representation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainEntity {
    pub id: i64,
    pub authority: String,
    pub redirects: NotFoundRedirects,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NotFoundType {
    BaseUrl,
    Regular404,
    InvalidShortUrl,
}

/// Resolve `{DOMAIN}` and `{ORIGINAL_PATH}` placeholders in a not-found redirect template URL.
/// Matches PHP `NotFoundRedirectResolver::resolvePlaceholders`.
#[must_use]
pub fn resolve_not_found_redirect_url(
    template: &str,
    current_authority: &str,
    current_path: &str,
) -> String {
    let encoded_domain_ph = urlencoding::encode(DOMAIN_PLACEHOLDER);
    let encoded_path_ph = urlencoding::encode(ORIGINAL_PATH_PLACEHOLDER);

    let Ok(mut parsed) = Url::parse(template) else {
        return template
            .replace(DOMAIN_PLACEHOLDER, current_authority)
            .replace(ORIGINAL_PATH_PLACEHOLDER, current_path);
    };

    let new_path = parsed
        .path()
        .replace(DOMAIN_PLACEHOLDER, current_authority)
        .replace(encoded_domain_ph.as_ref(), current_authority)
        .replace(ORIGINAL_PATH_PLACEHOLDER, current_path)
        .replace(encoded_path_ph.as_ref(), current_path)
        .replace("//", "/");
    parsed.set_path(&new_path);

    if let Some(q) = parsed.query() {
        let enc_authority = urlencoding::encode(current_authority);
        let enc_path = urlencoding::encode(current_path);
        let new_query = q
            .replace(DOMAIN_PLACEHOLDER, enc_authority.as_ref())
            .replace(encoded_domain_ph.as_ref(), enc_authority.as_ref())
            .replace(ORIGINAL_PATH_PLACEHOLDER, enc_path.as_ref())
            .replace(encoded_path_ph.as_ref(), enc_path.as_ref());
        parsed.set_query(Some(&new_query));
    }

    parsed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_placeholders_in_path_and_query() {
        let resolved = resolve_not_found_redirect_url(
            "https://fallback.example.com/{DOMAIN}{ORIGINAL_PATH}?from={DOMAIN}&path={ORIGINAL_PATH}",
            "s.test",
            "/missing/slug",
        );
        assert_eq!(
            resolved,
            "https://fallback.example.com/s.test/missing/slug?from=s.test&path=%2Fmissing%2Fslug"
        );
    }

    #[test]
    fn not_found_redirects_serializes_regular_404_as_expected() {
        let redirects = NotFoundRedirects::new(
            Some("https://example.com/base".to_string()),
            Some("https://example.com/404".to_string()),
            Some("https://example.com/invalid".to_string()),
        );
        let value = serde_json::to_value(&redirects).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "baseUrlRedirect": "https://example.com/base",
                "regular404Redirect": "https://example.com/404",
                "invalidShortUrlRedirect": "https://example.com/invalid"
            })
        );
    }
}
