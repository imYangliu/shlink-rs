use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Real-time update topics matching Shlink's `Topic` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RealTimeUpdatesTopic {
    #[serde(rename = "NEW_VISIT")]
    NewVisit,
    #[serde(rename = "NEW_SHORT_URL_VISIT")]
    NewShortUrlVisit,
    #[serde(rename = "NEW_ORPHAN_VISIT")]
    NewOrphanVisit,
    #[serde(rename = "NEW_SHORT_URL")]
    NewShortUrl,
}

impl RealTimeUpdatesTopic {
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[Self::NewVisit, Self::NewShortUrlVisit, Self::NewOrphanVisit, Self::NewShortUrl]
    }

    #[must_use]
    pub const fn env_name(self) -> &'static str {
        match self {
            Self::NewVisit => "NEW_VISIT",
            Self::NewShortUrlVisit => "NEW_SHORT_URL_VISIT",
            Self::NewOrphanVisit => "NEW_ORPHAN_VISIT",
            Self::NewShortUrl => "NEW_SHORT_URL",
        }
    }

    #[must_use]
    pub fn from_env_name(raw: &str) -> Option<Self> {
        match raw.trim() {
            "NEW_VISIT" => Some(Self::NewVisit),
            "NEW_SHORT_URL_VISIT" => Some(Self::NewShortUrlVisit),
            "NEW_ORPHAN_VISIT" => Some(Self::NewOrphanVisit),
            "NEW_SHORT_URL" => Some(Self::NewShortUrl),
            _ => None,
        }
    }

    #[must_use]
    pub fn topic_url(self, short_code: Option<&str>) -> String {
        match self {
            Self::NewVisit => "https://shlink.io/new-visit".to_string(),
            Self::NewShortUrlVisit => {
                format!("https://shlink.io/new-visit/{}", short_code.unwrap_or(""))
            }
            Self::NewOrphanVisit => "https://shlink.io/new-orphan-visit".to_string(),
            Self::NewShortUrl => "https://shlink.io/new-short-url".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RealTimeUpdate {
    pub topic: String,
    pub payload: Value,
}

impl RealTimeUpdate {
    #[must_use]
    pub fn new(topic: impl Into<String>, payload: Value) -> Self {
        Self { topic: topic.into(), payload }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_topic_urls() {
        assert_eq!(RealTimeUpdatesTopic::NewVisit.topic_url(None), "https://shlink.io/new-visit");
        assert_eq!(
            RealTimeUpdatesTopic::NewShortUrlVisit.topic_url(Some("abc123")),
            "https://shlink.io/new-visit/abc123"
        );
        assert_eq!(
            RealTimeUpdatesTopic::NewOrphanVisit.topic_url(None),
            "https://shlink.io/new-orphan-visit"
        );
        assert_eq!(
            RealTimeUpdatesTopic::NewShortUrl.topic_url(None),
            "https://shlink.io/new-short-url"
        );
    }
}
