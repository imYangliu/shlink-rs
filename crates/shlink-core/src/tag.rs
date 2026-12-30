use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::visit::VisitsSummary;

/// Normalize a single tag: trim whitespace, replace spaces with `-`, lowercase.
#[must_use]
pub fn normalize_tag(raw: &str) -> String {
    raw.trim().replace(' ', "-").to_ascii_lowercase()
}

/// Normalize, filter empty, deduplicate, and sort tags ascending.
#[must_use]
pub fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut set = BTreeSet::new();
    for tag in tags {
        let normalized = normalize_tag(tag);
        if !normalized.is_empty() {
            set.insert(normalized);
        }
    }
    set.into_iter().collect()
}

/// Tag with usage and visit statistics (`GET /rest/v{v}/tags/stats`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagInfo {
    pub tag: String,
    pub short_urls_count: u64,
    pub visits_summary: VisitsSummary,
}

impl TagInfo {
    #[must_use]
    pub const fn new(tag: String, short_urls_count: u64, visits_summary: VisitsSummary) -> Self {
        Self { tag, short_urls_count, visits_summary }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagRenaming {
    pub old_name: String,
    pub new_name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_dedups_and_sorts_tags() {
        let input = vec![
            "  Foo Bar  ".to_string(),
            "baz".to_string(),
            "FOO-BAR".to_string(),
            "   ".to_string(),
            "alpha".to_string(),
        ];
        assert_eq!(
            normalize_tags(&input),
            vec!["alpha".to_string(), "baz".to_string(), "foo-bar".to_string()]
        );
    }
}
