use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
pub use chrono_tz::Tz;

/// Format a UTC `DateTime` in PHP Atom format (`YYYY-MM-DDTHH:MM:SS+00:00`).
#[must_use]
pub fn format_atom(dt: &DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, false)
}

/// Parse an ISO-8601 / RFC 3339 date/time string into `DateTime<Utc>`.
/// Accepts full RFC 3339 timestamps as well as `YYYY-MM-DD HH:MM:SS` or `YYYY-MM-DD` (midnight UTC).
#[must_use]
pub fn parse_iso_datetime(raw: &str) -> Option<DateTime<Utc>> {
    parse_in_timezone(raw, Tz::UTC)
}

/// Explicit offsets win. Reject ambiguous and nonexistent local times at DST changes.
#[must_use]
pub fn parse_in_timezone(raw: &str, zone: Tz) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }

    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M"] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return zone.from_local_datetime(&ndt).single().map(|dt| dt.to_utc());
        }
    }

    if let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return zone.from_local_datetime(&nd.and_hms_opt(0, 0, 0)?).single().map(|dt| dt.to_utc());
    }

    None
}

pub mod atom_date {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{format_atom, parse_iso_datetime};

    pub fn serialize<S>(dt: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&format_atom(dt))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<DateTime<Utc>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        parse_iso_datetime(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid ISO-8601 datetime: '{raw}'")))
    }
}

pub mod opt_atom_date {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{format_atom, parse_iso_datetime};

    pub fn serialize<S>(dt: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match dt {
            Some(v) => serializer.serialize_some(&format_atom(v)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<DateTime<Utc>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<String>::deserialize(deserializer)?;
        match opt {
            None => Ok(None),
            Some(raw) if raw.trim().is_empty() => Ok(None),
            Some(raw) => parse_iso_datetime(&raw).map(Some).ok_or_else(|| {
                serde::de::Error::custom(format!("invalid ISO-8601 datetime: '{raw}'"))
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_dates_respect_zone_offsets_and_dst() {
        let zone = chrono_tz::Asia::Shanghai;
        for raw in [
            "2027-01-01",
            "2027-01-01 00:00:00",
            "2027-01-01T00:00:00",
            "2027-01-01T00:00:00+08:00",
            "2026-12-31T16:00:00Z",
        ] {
            assert_eq!(
                super::parse_in_timezone(raw, zone),
                super::parse_iso_datetime("2026-12-31T16:00:00Z")
            );
        }
        for raw in ["2026-03-08 02:30:00", "2026-11-01 01:30:00"] {
            assert!(super::parse_in_timezone(raw, chrono_tz::America::New_York).is_none());
        }
    }

    use super::*;

    #[test]
    fn formats_and_parses_atom_dates() {
        let dt = parse_iso_datetime("2026-01-02T03:04:05+00:00").unwrap();
        assert_eq!(format_atom(&dt), "2026-01-02T03:04:05+00:00");

        let from_z = parse_iso_datetime("2026-01-02T03:04:05Z").unwrap();
        assert_eq!(from_z, dt);

        let from_date_only = parse_iso_datetime("2026-01-02").unwrap();
        assert_eq!(format_atom(&from_date_only), "2026-01-02T00:00:00+00:00");

        assert!(parse_iso_datetime("not-a-date").is_none());
        assert!(parse_iso_datetime("").is_none());
    }
}
