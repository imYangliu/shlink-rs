//! Core domain models, configuration, error types, and business rules for Shlink-RS.

pub mod api_key;
pub mod config;
pub mod crypto;
pub mod domain;
pub mod error;
pub mod importer;
pub mod ip;
pub mod pagination;
pub mod realtime;
pub mod redirect_rule;
pub mod serde_dates;
pub mod short_url;
pub mod tag;
pub mod user_agent;
pub mod visit;

pub use api_key::{ApiKey, ApiKeyMeta, Role, RoleDefinition};
pub use config::{
    AppConfig, CorsAllowOrigin, CorsConfig, DbConfig, DbDriver, DeleteShortUrlsConfig,
    ExtraPathMode, GeoLiteConfig, GeolocationStrategy, LogsFormat, MatomoConfig, MercureConfig,
    MercureVersion, NotFoundRedirectConfig, RabbitMqConfig, RealTimeUpdatesConfig,
    RedirectCacheVisibility, RedirectConfig, RedirectStatus, RedisConfig, RobotsConfig,
    ServerConfig, TrackingConfig, UrlShortenerConfig, WebhookConfig, WebhookEndpoint,
};
pub use crypto::{
    DEFAULT_SHORT_CODE_LENGTH, MIN_SHORT_CODE_LENGTH, generate_random_short_code, hash_api_key,
    long_url_hash,
};
pub use domain::{
    DEFAULT_AUTHORITY, DomainEntity, DomainItem, NotFoundRedirects, NotFoundType,
    resolve_not_found_redirect_url,
};
pub use error::{CoreError, CoreResult, ProblemDetails};
pub use importer::{
    ImportParams, ImportResult, ImportSource, ImportedDomainRedirects, ImportedOrphanVisit,
    ImportedRedirectCondition, ImportedRedirectRule, ImportedShortUrl, ImportedShortUrlMeta,
    ImportedVisit,
};
pub use ip::{
    LOCALHOST_IPV4, LOCALHOST_IPV6, anonymize_ip, ip_matches_groups, ip_matches_pattern,
    is_static_ip_cidr_or_wildcard,
};
pub use pagination::{
    ALL_ITEMS_PER_PAGE, DEFAULT_SHORT_URLS_ITEMS_PER_PAGE, DateRange, ListOrphanVisitsParams,
    ListShortUrlsParams, ListTagsParams, ListVisitsParams, OrderDirection, Ordering, Pagination,
    ShortUrlOrderableField, TagOrderableField, TagsMode, parse_order_by_raw, parse_order_by_strict,
};
pub use realtime::{RealTimeUpdate, RealTimeUpdatesTopic};
pub use redirect_rule::{
    ISO_COUNTRY_CODES, RedirectCondition, RedirectConditionType, RedirectContext,
    RedirectRuleMatcher, SetShortUrlRedirectRule, ShortUrlRedirectRule,
};
pub use short_url::{
    ShortUrlCreation, ShortUrlCreationInput, ShortUrlDto, ShortUrlEdition, ShortUrlEntity,
    ShortUrlIdentifier, ShortUrlMeta, ShortUrlMode, ShortUrlStringifier, TITLE_MAX_LENGTH,
    TriState, build_redirect_url, crop_title, normalize_and_validate_slug, normalize_base_path,
    normalize_domain_authority, validate_long_url, validate_short_url_creation,
};
pub use tag::{TagInfo, TagRenaming, normalize_tag, normalize_tags};
pub use user_agent::{
    Browser, DeviceType, accept_language_to_locales, is_crawler, match_language, normalize_locale,
    split_locale,
};
pub use visit::{
    GeolocationDbUpdate, GeolocationDbUpdateStatus, OrphanVisitDto, OrphanVisitType, VisitDto,
    VisitLocationDto, VisitStats, VisitType, Visitor, VisitsSummary, crop_utf8_chars,
};
