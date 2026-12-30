use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// Device types matched from User-Agent strings, matching Shlink's `DeviceType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceType {
    Android,
    Ios,
    Mobile,
    Windows,
    Macos,
    Linux,
    Chromeos,
    Desktop,
}

impl DeviceType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Android => "android",
            Self::Ios => "ios",
            Self::Mobile => "mobile",
            Self::Windows => "windows",
            Self::Macos => "macos",
            Self::Linux => "linux",
            Self::Chromeos => "chromeos",
            Self::Desktop => "desktop",
        }
    }

    #[must_use]
    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value {
            "android" => Some(Self::Android),
            "ios" => Some(Self::Ios),
            "mobile" => Some(Self::Mobile),
            "windows" => Some(Self::Windows),
            "macos" => Some(Self::Macos),
            "linux" => Some(Self::Linux),
            "chromeos" => Some(Self::Chromeos),
            "desktop" => Some(Self::Desktop),
            _ => None,
        }
    }

    /// Determine matching device types from a User-Agent string.
    #[must_use]
    pub fn match_from_user_agent(user_agent: &str) -> Vec<Self> {
        if user_agent.contains("iPhone")
            || user_agent.contains("iPad")
            || user_agent.contains("iPod")
        {
            return vec![Self::Ios, Self::Mobile];
        }
        if user_agent.contains("Android") {
            return vec![Self::Android, Self::Mobile];
        }
        if user_agent.contains("CrOS") {
            return vec![Self::Chromeos, Self::Desktop];
        }
        if user_agent.contains("Windows") {
            return vec![Self::Windows, Self::Desktop];
        }
        if user_agent.contains("Macintosh") || user_agent.contains("Mac OS X") {
            return vec![Self::Macos, Self::Desktop];
        }
        if user_agent.contains("Linux") {
            return vec![Self::Linux, Self::Desktop];
        }
        Vec::new()
    }
}

/// Browsers matched from User-Agent strings, matching Shlink's `Browser` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Browser {
    Chrome,
    Firefox,
    Edge,
    Safari,
    Opera,
    AndroidBrowser,
}

impl Browser {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Firefox => "firefox",
            Self::Edge => "edge",
            Self::Safari => "safari",
            Self::Opera => "opera",
            Self::AndroidBrowser => "android_browser",
        }
    }

    #[must_use]
    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value {
            "chrome" => Some(Self::Chrome),
            "firefox" => Some(Self::Firefox),
            "edge" => Some(Self::Edge),
            "safari" => Some(Self::Safari),
            "opera" => Some(Self::Opera),
            "android_browser" => Some(Self::AndroidBrowser),
            _ => None,
        }
    }

    /// Determine browser from a User-Agent string.
    #[must_use]
    pub fn match_from_user_agent(user_agent: &str) -> Option<Self> {
        if user_agent.contains("OPR/") || user_agent.contains("Opera") {
            return Some(Self::Opera);
        }
        if user_agent.contains("Edg/")
            || user_agent.contains("Edge/")
            || user_agent.contains("EdgA/")
            || user_agent.contains("EdgiOS/")
        {
            return Some(Self::Edge);
        }
        if user_agent.contains("Firefox/") || user_agent.contains("FxiOS/") {
            return Some(Self::Firefox);
        }
        if user_agent.contains("Android")
            && user_agent.contains("Version/")
            && user_agent.contains("Safari/")
            && !user_agent.contains("Chrome/")
        {
            return Some(Self::AndroidBrowser);
        }
        if user_agent.contains("Chrome/")
            || user_agent.contains("CriOS/")
            || user_agent.contains("HeadlessChrome/")
        {
            return Some(Self::Chrome);
        }
        if user_agent.contains("Safari/") {
            return Some(Self::Safari);
        }
        None
    }
}

static CRAWLER_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:bot|crawl|spider|slurp|archiver|transcoder|facebookexternalhit|cf-facebook|facebot|twitterbot|idg twitter links resolver|linkedinbot|whatsapp|telegrambot|slackbot|discordbot|pinterest|applebot|googlebot|bingbot|yandex|baiduspider|duckduckbot|sogou|exabot|semrush|ahrefs|mj12bot|dotbot|petalbot|bytespider|gptbot|claudebot|anthropic|guzzlehttp|curl/|wget/|python-requests|python-urllib|go-http-client|java/|apache-httpclient|okhttp|axios/|node-fetch|undici|postmanruntime|insomnia|httpie|scrapy|libwww-perl|headlesschrome|phantomjs|selenium|puppeteer|playwright)",
    )
    .expect("valid crawler regex")
});

/// Detect whether a User-Agent string belongs to a known bot/crawler.
#[must_use]
pub fn is_crawler(user_agent: &str) -> bool {
    let trimmed = user_agent.trim();
    if trimmed.is_empty() {
        return false;
    }
    CRAWLER_REGEX.is_match(trimmed)
}

/// Normalize a locale tag (trim, lowercase, `_` -> `-`).
#[must_use]
pub fn normalize_locale(locale: &str) -> String {
    locale.trim().replace('_', "-").to_ascii_lowercase()
}

/// Split a normalized locale into `(language, Option<country>)`.
#[must_use]
pub fn split_locale(locale: &str) -> (&str, Option<&str>) {
    match locale.split_once('-') {
        Some((lang, country)) => (lang, Some(country)),
        None => (locale, None),
    }
}

/// Parse an `Accept-Language` header into normalized locales meeting `min_quality`, ignoring `*`.
#[must_use]
pub fn accept_language_to_locales(header: &str, min_quality: f32) -> Vec<String> {
    let mut locales = Vec::new();

    for entry in header.split(',') {
        let mut parts = entry.splitn(2, ';');
        let raw_lang = parts.next().unwrap_or("");
        let normalized = normalize_locale(raw_lang);
        if normalized.is_empty() || normalized == "*" {
            continue;
        }

        let quality = parts
            .next()
            .and_then(|q_part| {
                q_part.split(';').find_map(|param| {
                    let (k, v) = param.trim().split_once('=')?;
                    if k.trim().eq_ignore_ascii_case("q") {
                        v.trim().parse::<f32>().ok()
                    } else {
                        None
                    }
                })
            })
            .unwrap_or(1.0);

        if quality >= min_quality {
            locales.push(normalized);
        }
    }

    locales
}

/// Match an `Accept-Language` header against a target language/locale (e.g. `en`, `en-UK`, `es-ES`).
#[must_use]
pub fn match_language(accept_language: &str, target: &str) -> bool {
    let trimmed = accept_language.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return false;
    }

    let normalized_target = normalize_locale(target);
    if normalized_target.is_empty() {
        return false;
    }
    let (match_lang, match_country) = split_locale(&normalized_target);

    accept_language_to_locales(trimmed, 0.9).into_iter().any(|accepted| {
        let (lang, country) = split_locale(&accepted);
        if lang != match_lang {
            return false;
        }
        match_country.is_none() || match_country == country
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANDROID_UA: &str = "Mozilla/5.0 (Linux; Android 13) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/109.0.5414.86 Mobile Safari/537.36";
    const IOS_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 16_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) FxiOS/109.0 Mobile/15E148 Safari/605.1.15";
    const WINDOWS_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/138.0.0.0 Safari/537.36 Edg/138.0.3351.95";
    const LINUX_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/81.0.4044.113 Safari/537.36";
    const MACOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_5) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.4 Safari/605.1.15";
    const CHROMEOS_UA: &str = "Mozilla/5.0 (X11; CrOS x86_64 16181.61.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.6998.198 Safari/537.36";
    const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";
    const FIREFOX_UA: &str =
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:148.0) Gecko/20100101 Firefox/148.0";
    const EDGE_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36 Edg/146.0.3856.62";
    const SAFARI_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_4) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
    const OPERA_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36 OPR/128.0.0.0";
    const ANDROID_BROWSER_UA: &str = "Mozilla/5.0 (Linux; U; Android 4.4.2; en-us; SM-T530NU Build/KOT49H) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Safari/537.36";

    #[test]
    fn detects_devices_correctly() {
        assert_eq!(
            DeviceType::match_from_user_agent(ANDROID_UA),
            vec![DeviceType::Android, DeviceType::Mobile]
        );
        assert_eq!(
            DeviceType::match_from_user_agent(IOS_UA),
            vec![DeviceType::Ios, DeviceType::Mobile]
        );
        assert_eq!(
            DeviceType::match_from_user_agent(WINDOWS_UA),
            vec![DeviceType::Windows, DeviceType::Desktop]
        );
        assert_eq!(
            DeviceType::match_from_user_agent(LINUX_UA),
            vec![DeviceType::Linux, DeviceType::Desktop]
        );
        assert_eq!(
            DeviceType::match_from_user_agent(MACOS_UA),
            vec![DeviceType::Macos, DeviceType::Desktop]
        );
        assert_eq!(
            DeviceType::match_from_user_agent(CHROMEOS_UA),
            vec![DeviceType::Chromeos, DeviceType::Desktop]
        );
        assert_eq!(DeviceType::match_from_user_agent("unknown"), Vec::<DeviceType>::new());
    }

    #[test]
    fn detects_browsers_correctly() {
        assert_eq!(Browser::match_from_user_agent(CHROME_UA), Some(Browser::Chrome));
        assert_eq!(Browser::match_from_user_agent(FIREFOX_UA), Some(Browser::Firefox));
        assert_eq!(Browser::match_from_user_agent(EDGE_UA), Some(Browser::Edge));
        assert_eq!(Browser::match_from_user_agent(SAFARI_UA), Some(Browser::Safari));
        assert_eq!(Browser::match_from_user_agent(OPERA_UA), Some(Browser::Opera));
        assert_eq!(
            Browser::match_from_user_agent(ANDROID_BROWSER_UA),
            Some(Browser::AndroidBrowser)
        );
        assert_eq!(Browser::match_from_user_agent("unknown"), None);
    }

    #[test]
    fn detects_bots_and_non_bots() {
        assert!(!is_crawler(CHROME_UA));
        assert!(!is_crawler(FIREFOX_UA));
        assert!(!is_crawler(""));
        assert!(is_crawler("cf-facebook"));
        assert!(is_crawler("IDG Twitter Links Resolver"));
        assert!(is_crawler("guzzlehttp"));
        assert!(is_crawler("Googlebot/2.1 (+http://www.google.com/bot.html)"));
    }

    #[test]
    fn matches_accept_language_header() {
        assert!(!match_language("", ""));
        assert!(!match_language("*", ""));
        assert!(match_language("en", "en"));
        assert!(match_language("es, en,fr", "en"));
        assert!(match_language("es, en-US,fr", "EN"));
        assert!(match_language("es_ES", "es-ES"));
        assert!(!match_language("en-US,es-ES;q=0.6", "es-ES"));
        assert!(match_language("en-US,es-ES;q=0.9", "es-ES"));
        assert!(match_language("en-UK", "en-uk"));
        assert!(match_language("en-UK", "en"));
        assert!(!match_language("es-AR", "en"));
        assert!(!match_language("fr", "fr-FR"));
    }
}
