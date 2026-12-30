use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

pub type CoreResult<T> = Result<T, CoreError>;

const PROBLEM_TYPE_PREFIX: &str = "https://shlink.io/api/error/";

/// RFC 7807 `application/problem+json` response payload matching Shlink's error contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProblemDetails {
    #[serde(rename = "type")]
    pub problem_type: String,
    pub title: String,
    pub detail: String,
    pub status: u16,
    #[serde(flatten)]
    pub additional: BTreeMap<String, Value>,
}

impl ProblemDetails {
    #[must_use]
    pub fn new(
        code: &str,
        title: impl Into<String>,
        detail: impl Into<String>,
        status: u16,
    ) -> Self {
        Self {
            problem_type: format!("{PROBLEM_TYPE_PREFIX}{code}"),
            title: title.into(),
            detail: detail.into(),
            status,
            additional: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_field(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.additional.insert(key.into(), value.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("Expected one of the following authentication headers, [\"{headers}\"], but none were provided", headers = expected_headers.join("\", \""))]
    MissingAuthenticationHeader { expected_headers: Vec<String> },

    #[error("Expected authentication to be provided in \"{param}\" query param")]
    MissingAuthenticationQueryParam { param: String },

    #[error("Provided API key does not exist or is invalid.")]
    InvalidApiKey,

    #[error("Provided request does not contain a valid JSON body.")]
    MalformedBody,

    #[error("Provided data is not valid")]
    Validation { invalid_elements: Vec<String>, reasons: BTreeMap<String, String> },

    #[error("Provided slug \"{slug}\" is already in use{}.", domain.as_ref().map_or_else(String::new, |d| format!(" for domain \"{d}\"")))]
    NonUniqueSlug { slug: String, domain: Option<String> },

    #[error("{0}")]
    ForbiddenTagOperation(String),

    #[error("No URL found with short code \"{short_code}\"{}", domain.as_ref().map_or_else(String::new, |d| format!(" for domain \"{d}\"")))]
    ShortUrlNotFound { short_code: String, domain: Option<String> },

    #[error("Tag with name \"{0}\" could not be found")]
    TagNotFound(String),

    #[error("Domain with id \"{0}\" could not be found")]
    DomainNotFoundById(String),

    #[error("Domain with authority \"{0}\" could not be found")]
    DomainNotFoundByAuthority(String),

    #[error("API key with name \"{0}\" not found")]
    ApiKeyNotFound(String),

    #[error("Route not found")]
    RouteNotFound,

    #[error("You cannot rename tag {old_name} to {new_name}, because it already exists")]
    TagConflict { old_name: String, new_name: String },

    #[error("An API key with name \"{0}\" already exists")]
    ApiKeyConflict(String),

    #[error("Impossible to delete short URL with short code \"{short_code}\"{}, since it has more than \"{threshold}\" visits.", domain.as_ref().map_or_else(String::new, |d| format!(" for domain \"{d}\"")))]
    DeleteShortUrlThreshold { short_code: String, domain: Option<String>, threshold: u64 },

    #[error("This Shlink instance is not integrated with a mercure hub.")]
    MercureNotConfigured,

    #[error("internal server error: {0}")]
    Internal(String),
}

impl CoreError {
    #[must_use]
    pub fn validation(elements: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut reasons = BTreeMap::new();
        let mut invalid_elements = Vec::new();
        for (field, reason) in elements {
            if !reasons.contains_key(&field) {
                invalid_elements.push(field.clone());
            }
            reasons.insert(field, reason);
        }
        Self::Validation { invalid_elements, reasons }
    }

    #[must_use]
    pub fn forbidden_tag_deletion() -> Self {
        Self::ForbiddenTagOperation("You are not allowed to delete tags".to_string())
    }

    #[must_use]
    pub fn forbidden_tag_renaming() -> Self {
        Self::ForbiddenTagOperation("You are not allowed to rename tags".to_string())
    }

    #[must_use]
    pub fn status_code(&self) -> u16 {
        match self {
            Self::MissingAuthenticationHeader { .. }
            | Self::MissingAuthenticationQueryParam { .. }
            | Self::InvalidApiKey => 401,
            Self::InvalidConfig(_)
            | Self::InvalidArgument(_)
            | Self::MalformedBody
            | Self::Validation { .. }
            | Self::NonUniqueSlug { .. } => 400,
            Self::ForbiddenTagOperation(_) => 403,
            Self::NotFound(_)
            | Self::ShortUrlNotFound { .. }
            | Self::TagNotFound(_)
            | Self::DomainNotFoundById(_)
            | Self::DomainNotFoundByAuthority(_)
            | Self::ApiKeyNotFound(_)
            | Self::RouteNotFound => 404,
            Self::Conflict(_) | Self::TagConflict { .. } | Self::ApiKeyConflict(_) => 409,
            Self::DeleteShortUrlThreshold { .. } => 422,
            Self::MercureNotConfigured => 501,
            Self::Internal(_) => 500,
        }
    }

    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn to_problem_details(&self) -> ProblemDetails {
        match self {
            Self::MissingAuthenticationHeader { expected_headers } => ProblemDetails::new(
                "missing-authentication",
                "Invalid authorization",
                self.to_string(),
                401,
            )
            .with_field("expectedHeaders", expected_headers.clone()),

            Self::MissingAuthenticationQueryParam { param } => ProblemDetails::new(
                "missing-authentication",
                "Invalid authorization",
                self.to_string(),
                401,
            )
            .with_field("param", param.clone()),

            Self::InvalidApiKey => {
                ProblemDetails::new("invalid-api-key", "Invalid API key", self.to_string(), 401)
            }

            Self::MalformedBody => ProblemDetails::new(
                "malformed-request-body",
                "Malformed request body",
                self.to_string(),
                400,
            ),

            Self::Validation { invalid_elements, .. } => ProblemDetails::new(
                "invalid-data",
                "Invalid data",
                "Provided data is not valid",
                400,
            )
            .with_field("invalidElements", invalid_elements.clone()),

            Self::InvalidConfig(_) | Self::InvalidArgument(_) => {
                ProblemDetails::new("invalid-data", "Invalid data", self.to_string(), 400)
            }

            Self::NonUniqueSlug { slug, domain } => {
                let mut pd = ProblemDetails::new(
                    "non-unique-slug",
                    "Invalid custom slug",
                    self.to_string(),
                    400,
                )
                .with_field("customSlug", slug.clone());
                if let Some(d) = domain {
                    pd = pd.with_field("domain", d.clone());
                }
                pd
            }

            Self::ForbiddenTagOperation(_) => ProblemDetails::new(
                "forbidden-tag-operation",
                "Forbidden tag operation",
                self.to_string(),
                403,
            ),

            Self::ShortUrlNotFound { short_code, domain } => {
                let mut pd = ProblemDetails::new(
                    "short-url-not-found",
                    "Short URL not found",
                    self.to_string(),
                    404,
                )
                .with_field("shortCode", short_code.clone());
                if let Some(d) = domain {
                    pd = pd.with_field("domain", d.clone());
                }
                pd
            }

            Self::TagNotFound(tag) => {
                ProblemDetails::new("tag-not-found", "Tag not found", self.to_string(), 404)
                    .with_field("tag", tag.clone())
            }

            Self::DomainNotFoundById(id) => {
                ProblemDetails::new("domain-not-found", "Domain not found", self.to_string(), 404)
                    .with_field("id", id.clone())
            }

            Self::DomainNotFoundByAuthority(authority) => {
                ProblemDetails::new("domain-not-found", "Domain not found", self.to_string(), 404)
                    .with_field("authority", authority.clone())
            }

            Self::ApiKeyNotFound(name) => {
                ProblemDetails::new("api-key-not-found", "API key not found", self.to_string(), 404)
                    .with_field("name", name.clone())
            }

            Self::RouteNotFound | Self::NotFound(_) => {
                ProblemDetails::new("not-found", "Not Found", self.to_string(), 404)
            }

            Self::TagConflict { old_name, new_name } => {
                ProblemDetails::new("tag-conflict", "Tag conflict", self.to_string(), 409)
                    .with_field("oldName", old_name.clone())
                    .with_field("newName", new_name.clone())
            }

            Self::ApiKeyConflict(name) => {
                ProblemDetails::new("api-key-conflict", "API key conflict", self.to_string(), 409)
                    .with_field("name", name.clone())
            }

            Self::Conflict(_) => ProblemDetails::new("conflict", "Conflict", self.to_string(), 409),

            Self::DeleteShortUrlThreshold { short_code, domain, threshold } => {
                let mut pd = ProblemDetails::new(
                    "invalid-short-url-deletion",
                    "Cannot delete short URL",
                    self.to_string(),
                    422,
                )
                .with_field("shortCode", short_code.clone())
                .with_field("threshold", *threshold);
                if let Some(d) = domain {
                    pd = pd.with_field("domain", d.clone());
                }
                pd
            }

            Self::MercureNotConfigured => ProblemDetails::new(
                "mercure-not-configured",
                "Mercure integration not configured",
                self.to_string(),
                501,
            ),

            Self::Internal(_) => ProblemDetails::new(
                "internal-server-error",
                "Internal Server Error",
                "An internal error occurred.".to_string(),
                500,
            ),
        }
    }
}

impl From<&CoreError> for ProblemDetails {
    fn from(err: &CoreError) -> Self {
        err.to_problem_details()
    }
}

impl fmt::Display for ProblemDetails {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {} ({}): {}", self.status, self.title, self.problem_type, self.detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_error_maps_to_rfc7807() {
        let err = CoreError::validation([
            ("maxVisits".to_string(), "must be positive".to_string()),
            ("validSince".to_string(), "invalid date".to_string()),
        ]);
        let pd = err.to_problem_details();
        assert_eq!(pd.status, 400);
        assert_eq!(pd.problem_type, "https://shlink.io/api/error/invalid-data");
        assert_eq!(pd.title, "Invalid data");
        assert_eq!(pd.detail, "Provided data is not valid");
        assert_eq!(
            pd.additional.get("invalidElements"),
            Some(&serde_json::json!(["maxVisits", "validSince"]))
        );
    }

    #[test]
    fn short_url_not_found_includes_optional_domain() {
        let without_domain =
            CoreError::ShortUrlNotFound { short_code: "abc123".to_string(), domain: None }
                .to_problem_details();
        assert_eq!(without_domain.status, 404);
        assert_eq!(without_domain.problem_type, "https://shlink.io/api/error/short-url-not-found");
        assert_eq!(without_domain.additional.get("shortCode"), Some(&serde_json::json!("abc123")));
        assert!(!without_domain.additional.contains_key("domain"));

        let with_domain = CoreError::ShortUrlNotFound {
            short_code: "abc123".to_string(),
            domain: Some("s.test".to_string()),
        }
        .to_problem_details();
        assert_eq!(with_domain.additional.get("domain"), Some(&serde_json::json!("s.test")));
    }

    #[test]
    fn all_error_variants_map_to_expected_status_and_types() {
        let cases: Vec<(CoreError, u16, &str)> = vec![
            (
                CoreError::MissingAuthenticationHeader {
                    expected_headers: vec!["X-Api-Key".to_string()],
                },
                401,
                "https://shlink.io/api/error/missing-authentication",
            ),
            (
                CoreError::MissingAuthenticationQueryParam { param: "apiKey".to_string() },
                401,
                "https://shlink.io/api/error/missing-authentication",
            ),
            (CoreError::InvalidApiKey, 401, "https://shlink.io/api/error/invalid-api-key"),
            (CoreError::MalformedBody, 400, "https://shlink.io/api/error/malformed-request-body"),
            (
                CoreError::NonUniqueSlug { slug: "foo".to_string(), domain: None },
                400,
                "https://shlink.io/api/error/non-unique-slug",
            ),
            (
                CoreError::forbidden_tag_deletion(),
                403,
                "https://shlink.io/api/error/forbidden-tag-operation",
            ),
            (
                CoreError::TagNotFound("rust".to_string()),
                404,
                "https://shlink.io/api/error/tag-not-found",
            ),
            (
                CoreError::DomainNotFoundByAuthority("example.com".to_string()),
                404,
                "https://shlink.io/api/error/domain-not-found",
            ),
            (
                CoreError::ApiKeyNotFound("ci".to_string()),
                404,
                "https://shlink.io/api/error/api-key-not-found",
            ),
            (CoreError::RouteNotFound, 404, "https://shlink.io/api/error/not-found"),
            (
                CoreError::TagConflict { old_name: "a".to_string(), new_name: "b".to_string() },
                409,
                "https://shlink.io/api/error/tag-conflict",
            ),
            (
                CoreError::ApiKeyConflict("ci".to_string()),
                409,
                "https://shlink.io/api/error/api-key-conflict",
            ),
            (
                CoreError::DeleteShortUrlThreshold {
                    short_code: "abc".to_string(),
                    domain: None,
                    threshold: 15,
                },
                422,
                "https://shlink.io/api/error/invalid-short-url-deletion",
            ),
            (
                CoreError::MercureNotConfigured,
                501,
                "https://shlink.io/api/error/mercure-not-configured",
            ),
            (
                CoreError::Internal("boom".to_string()),
                500,
                "https://shlink.io/api/error/internal-server-error",
            ),
        ];

        for (err, expected_status, expected_type) in cases {
            let pd = err.to_problem_details();
            assert_eq!(pd.status, expected_status);
            assert_eq!(pd.problem_type, expected_type);
        }
    }
}
