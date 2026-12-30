use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::visit::OrphanVisitType;

pub const DEFAULT_SHORT_URLS_ITEMS_PER_PAGE: i64 = 10;
pub const ALL_ITEMS_PER_PAGE: i64 = -1;

/// Pagination metadata matching Shlink's `Pagination.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pagination {
    pub current_page: u64,
    pub pages_count: u64,
    pub items_per_page: u64,
    pub items_in_current_page: u64,
    pub total_items: u64,
}

impl Pagination {
    /// Compute pagination metadata from requested `page` (1-indexed), `items_per_page` (`-1` = all),
    /// and `total_items`.
    #[must_use]
    pub fn new(page: u64, items_per_page: i64, total_items: u64) -> Self {
        if items_per_page == -1 {
            return Self {
                current_page: 1,
                pages_count: 1,
                items_per_page: total_items.max(1),
                items_in_current_page: total_items,
                total_items,
            };
        }

        let per_page = u64::try_from(items_per_page).unwrap_or(1).max(1);
        let current_page = page.max(1);
        let pages_count = if total_items == 0 { 1 } else { total_items.div_ceil(per_page) };
        let offset = (current_page.saturating_sub(1)).saturating_mul(per_page);
        let items_in_current_page =
            if offset >= total_items { 0 } else { (total_items - offset).min(per_page) };

        Self {
            current_page,
            pages_count,
            items_per_page: per_page,
            items_in_current_page,
            total_items,
        }
    }

    /// Compute SQL `(offset, limit)` if pagination is bounded (`items_per_page >= 0`),
    /// or `None` when all items are requested (`items_per_page == -1`).
    #[must_use]
    pub fn offset_and_limit(page: u64, items_per_page: i64) -> Option<(u64, u64)> {
        if items_per_page == -1 {
            return None;
        }
        let limit = u64::try_from(items_per_page).unwrap_or(1).max(1);
        let offset = page.max(1).saturating_sub(1).saturating_mul(limit);
        Some((offset, limit))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum OrderDirection {
    #[default]
    Asc,
    Desc,
}

impl OrderDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Ordering<F> {
    pub field: Option<F>,
    pub direction: OrderDirection,
}

impl<F> Ordering<F> {
    #[must_use]
    pub const fn none() -> Self {
        Self { field: None, direction: OrderDirection::Asc }
    }

    #[must_use]
    pub const fn new(field: F, direction: OrderDirection) -> Self {
        Self { field: Some(field), direction }
    }
}

/// Parse Shlink `orderBy` query param format (`"{field}-{ASC|DESC}"` or `"{field}"`).
#[must_use]
pub fn parse_order_by_raw(raw: &str) -> (String, OrderDirection) {
    let trimmed = raw.trim();
    if let Some((field, dir)) = trimmed.rsplit_once('-') {
        let direction = match dir.to_ascii_uppercase().as_str() {
            "DESC" => OrderDirection::Desc,
            _ => OrderDirection::Asc,
        };
        return (field.to_string(), direction);
    }
    (trimmed.to_string(), OrderDirection::Asc)
}

/// Strictly parse Shlink `orderBy` query param format (`"{field}-{ASC|DESC}"` or `"{field}"`),
/// returning a `Validation` error (`orderBy`) if the direction suffix is not `ASC` or `DESC`.
pub fn parse_order_by_strict(raw: &str) -> CoreResult<(String, OrderDirection)> {
    let trimmed = raw.trim();
    if let Some((field, dir)) = trimmed.rsplit_once('-') {
        let direction = if dir.eq_ignore_ascii_case("ASC") {
            OrderDirection::Asc
        } else if dir.eq_ignore_ascii_case("DESC") {
            OrderDirection::Desc
        } else {
            return Err(CoreError::validation([(
                "orderBy".to_string(),
                format!("invalid orderBy direction '{dir}'; expected ASC or DESC"),
            )]));
        };
        return Ok((field.to_string(), direction));
    }
    Ok((trimmed.to_string(), OrderDirection::Asc))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShortUrlOrderableField {
    LongUrl,
    ShortCode,
    DateCreated,
    Title,
    Visits,
    NonBotVisits,
}

impl ShortUrlOrderableField {
    #[must_use]
    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw {
            "longUrl" => Some(Self::LongUrl),
            "shortCode" => Some(Self::ShortCode),
            "dateCreated" => Some(Self::DateCreated),
            "title" => Some(Self::Title),
            "visits" => Some(Self::Visits),
            "nonBotVisits" => Some(Self::NonBotVisits),
            _ => None,
        }
    }
}

impl Ordering<ShortUrlOrderableField> {
    #[must_use]
    pub fn from_optional_str(raw: Option<&str>) -> Self {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::none();
        };
        let (field_raw, dir) = parse_order_by_raw(raw);
        match ShortUrlOrderableField::from_str_opt(&field_raw) {
            Some(field) => Self::new(field, dir),
            None => Self::none(),
        }
    }

    pub fn try_from_optional_str(raw: Option<&str>) -> CoreResult<Self> {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(Self::none());
        };
        let (field_raw, dir) = parse_order_by_strict(raw)?;
        let Some(field) = ShortUrlOrderableField::from_str_opt(&field_raw) else {
            return Err(CoreError::validation([(
                "orderBy".to_string(),
                format!("invalid orderBy '{raw}'"),
            )]));
        };
        Ok(Self::new(field, dir))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TagOrderableField {
    Tag,
    ShortUrlsCount,
    Visits,
    NonBotVisits,
}

impl TagOrderableField {
    #[must_use]
    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw {
            "tag" => Some(Self::Tag),
            "shortUrlsCount" => Some(Self::ShortUrlsCount),
            "visits" => Some(Self::Visits),
            "nonBotVisits" => Some(Self::NonBotVisits),
            _ => None,
        }
    }
}

impl Ordering<TagOrderableField> {
    #[must_use]
    pub fn from_optional_str(raw: Option<&str>) -> Self {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::none();
        };
        let (field_raw, dir) = parse_order_by_raw(raw);
        match TagOrderableField::from_str_opt(&field_raw) {
            Some(field) => Self::new(field, dir),
            None => Self::none(),
        }
    }

    pub fn try_from_optional_str(raw: Option<&str>) -> CoreResult<Self> {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(Self::none());
        };
        let (field_raw, dir) = parse_order_by_strict(raw)?;
        let Some(field) = TagOrderableField::from_str_opt(&field_raw) else {
            return Err(CoreError::validation([(
                "orderBy".to_string(),
                format!("invalid orderBy '{raw}'"),
            )]));
        };
        Ok(Self::new(field, dir))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagsMode {
    #[default]
    Any,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DateRange {
    pub start_date: Option<DateTime<Utc>>,
    pub end_date: Option<DateTime<Utc>>,
}

impl DateRange {
    #[must_use]
    pub const fn new(start_date: Option<DateTime<Utc>>, end_date: Option<DateTime<Utc>>) -> Self {
        Self { start_date, end_date }
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start_date.is_none() && self.end_date.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListShortUrlsParams {
    pub page: u64,
    pub items_per_page: i64,
    pub search_term: Option<String>,
    pub tags: Vec<String>,
    pub tags_mode: TagsMode,
    pub exclude_tags: Vec<String>,
    pub exclude_tags_mode: TagsMode,
    pub order_by: Ordering<ShortUrlOrderableField>,
    pub date_range: DateRange,
    pub exclude_max_visits_reached: bool,
    pub exclude_past_valid_until: bool,
    pub domain: Option<String>,
    pub api_key_name: Option<String>,
}

impl Default for ListShortUrlsParams {
    fn default() -> Self {
        Self {
            page: 1,
            items_per_page: DEFAULT_SHORT_URLS_ITEMS_PER_PAGE,
            search_term: None,
            tags: Vec::new(),
            tags_mode: TagsMode::Any,
            exclude_tags: Vec::new(),
            exclude_tags_mode: TagsMode::Any,
            order_by: Ordering::none(),
            date_range: DateRange::default(),
            exclude_max_visits_reached: false,
            exclude_past_valid_until: false,
            domain: None,
            api_key_name: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListTagsParams {
    pub page: u64,
    pub items_per_page: i64,
    pub search_term: Option<String>,
    pub order_by: Ordering<TagOrderableField>,
}

impl Default for ListTagsParams {
    fn default() -> Self {
        Self {
            page: 1,
            items_per_page: ALL_ITEMS_PER_PAGE,
            search_term: None,
            order_by: Ordering::none(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListVisitsParams {
    pub page: u64,
    pub items_per_page: i64,
    pub date_range: DateRange,
    pub exclude_bots: bool,
    pub domain: Option<String>,
}

impl Default for ListVisitsParams {
    fn default() -> Self {
        Self {
            page: 1,
            items_per_page: ALL_ITEMS_PER_PAGE,
            date_range: DateRange::default(),
            exclude_bots: false,
            domain: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListOrphanVisitsParams {
    pub base: ListVisitsParams,
    pub orphan_type: Option<OrphanVisitType>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pagination_math_matches_shlink_contract() {
        let p1 = Pagination::new(1, 10, 6);
        assert_eq!(
            p1,
            Pagination {
                current_page: 1,
                pages_count: 1,
                items_per_page: 10,
                items_in_current_page: 6,
                total_items: 6,
            }
        );

        let p_empty = Pagination::new(1, 10, 0);
        assert_eq!(p_empty.pages_count, 1);
        assert_eq!(p_empty.items_in_current_page, 0);

        let p_last = Pagination::new(3, 10, 25);
        assert_eq!(p_last.pages_count, 3);
        assert_eq!(p_last.items_in_current_page, 5);

        let p_oob = Pagination::new(4, 10, 25);
        assert_eq!(p_oob.items_in_current_page, 0);

        let p_all = Pagination::new(2, -1, 42);
        assert_eq!(
            p_all,
            Pagination {
                current_page: 1,
                pages_count: 1,
                items_per_page: 42,
                items_in_current_page: 42,
                total_items: 42,
            }
        );

        let p_all_empty = Pagination::new(1, -1, 0);
        assert_eq!(p_all_empty.pages_count, 1);
        assert_eq!(p_all_empty.items_per_page, 1);
        assert_eq!(p_all_empty.items_in_current_page, 0);
    }

    #[test]
    fn parses_order_by_strings() {
        let o = Ordering::<ShortUrlOrderableField>::from_optional_str(Some("dateCreated-DESC"));
        assert_eq!(o.field, Some(ShortUrlOrderableField::DateCreated));
        assert_eq!(o.direction, OrderDirection::Desc);

        let t = Ordering::<TagOrderableField>::from_optional_str(Some("shortUrlsCount-ASC"));
        assert_eq!(t.field, Some(TagOrderableField::ShortUrlsCount));
        assert_eq!(t.direction, OrderDirection::Asc);
    }

    #[test]
    fn strict_order_by_validates_fields_and_directions() {
        assert_eq!(
            Ordering::<ShortUrlOrderableField>::try_from_optional_str(None).unwrap(),
            Ordering::none()
        );
        assert_eq!(
            Ordering::<ShortUrlOrderableField>::try_from_optional_str(Some("  ")).unwrap(),
            Ordering::none()
        );
        assert_eq!(
            Ordering::<ShortUrlOrderableField>::try_from_optional_str(Some("longUrl-ASC")).unwrap(),
            Ordering::new(ShortUrlOrderableField::LongUrl, OrderDirection::Asc)
        );
        assert_eq!(
            Ordering::<ShortUrlOrderableField>::try_from_optional_str(Some("visits")).unwrap(),
            Ordering::new(ShortUrlOrderableField::Visits, OrderDirection::Asc)
        );
        assert_eq!(
            Ordering::<TagOrderableField>::try_from_optional_str(Some("tag-DESC")).unwrap(),
            Ordering::new(TagOrderableField::Tag, OrderDirection::Desc)
        );

        for invalid in ["longUrl-BOGUS", "shortCode-UP", "unknownField-ASC", "longUrl-"] {
            let err = Ordering::<ShortUrlOrderableField>::try_from_optional_str(Some(invalid))
                .unwrap_err();
            let pd = err.to_problem_details();
            assert_eq!(pd.status, 400);
            assert_eq!(pd.problem_type, "https://shlink.io/api/error/invalid-data");
            assert_eq!(pd.additional.get("invalidElements"), Some(&serde_json::json!(["orderBy"])));
        }

        for invalid in ["tag-UP", "unknown-ASC", "tag-"] {
            let err =
                Ordering::<TagOrderableField>::try_from_optional_str(Some(invalid)).unwrap_err();
            let pd = err.to_problem_details();
            assert_eq!(pd.status, 400);
            assert_eq!(pd.additional.get("invalidElements"), Some(&serde_json::json!(["orderBy"])));
        }
    }
}
