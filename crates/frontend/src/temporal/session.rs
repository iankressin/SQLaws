use sqlws_ir::temporal::{MICROS_PER_DAY, MICROS_PER_SECOND};
use sqlws_ir::{
    Catalog, Collation, Date, IrError, SchemaName, SqlType, TableName, TableQualifier, Timestamp,
};

use super::TemporalError;
use super::numbers::integral_f64_to_i64;
use super::rules::ZoneRules;
use super::zones;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize)]
pub enum TextCollation {
    #[default]
    #[serde(skip)]
    Unspecified,
    #[serde(rename = "builtin_c_utf8")]
    BuiltinCUtf8,
}

impl TextCollation {
    /// The collation that this setting confirms, if any.
    #[must_use]
    pub const fn collation(self) -> Option<Collation> {
        match self {
            Self::Unspecified => None,
            Self::BuiltinCUtf8 => Some(Collation::BuiltinCUtf8),
        }
    }
}

/// `PostgreSQL` session settings that affect literal parsing and unqualified table resolution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionSettings {
    pub time_zone: SessionTimeZone,
    pub date_order: DateOrder,
    pub search_path: Vec<SchemaName>,
    pub text_collation: TextCollation,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            time_zone: SessionTimeZone::default(),
            date_order: DateOrder::default(),
            search_path: vec![SchemaName::public()],
            text_collation: TextCollation::default(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionTimeZone {
    Fixed(UtcOffset),
    Named(String),
}

/// Seconds east of UTC, the ISO 8601 sign convention.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct UtcOffset {
    seconds_east: i32,
}

/// `PostgreSQL` `DateStyle` field order for ambiguous numeric dates such as `01/02/03`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum DateOrder {
    #[default]
    Mdy,
    Dmy,
    Ymd,
}

impl Default for SessionTimeZone {
    fn default() -> Self {
        Self::Fixed(UtcOffset::UTC)
    }
}

impl UtcOffset {
    pub const UTC: Self = Self { seconds_east: 0 };

    #[must_use]
    pub const fn from_seconds_east(seconds_east: i32) -> Self {
        Self { seconds_east }
    }

    #[must_use]
    pub const fn seconds_east(self) -> i32 {
        self.seconds_east
    }

    pub(crate) const fn micros_east(self) -> i64 {
        self.seconds_east as i64 * MICROS_PER_SECOND
    }
}

impl SessionSettings {
    // PostgreSQL looks up schema-qualified names directly and searches `search_path` in order
    // for unqualified names, skipping schemas that do not hold the table.
    pub(crate) fn resolve_table(
        &self,
        catalog: &Catalog,
        qualifier: &TableQualifier,
    ) -> Result<TableName, IrError> {
        if let Some(schema) = qualifier.schema() {
            let table = TableName::new(schema.clone(), qualifier.name().clone());
            return catalog
                .table(&table)
                .map(|_| table)
                .ok_or_else(|| IrError::UnknownTable(qualifier.clone()));
        }
        for schema in &self.search_path {
            let candidate = TableName::new(schema.clone(), qualifier.name().clone());
            if catalog.table(&candidate).is_some() {
                return Ok(candidate);
            }
        }
        Err(IrError::UnknownTable(qualifier.clone()))
    }

    pub(crate) fn local_to_instant(&self, local: Timestamp) -> Result<Timestamp, TemporalError> {
        if !local.is_finite() {
            return Ok(local);
        }
        self.zone_rules()?.local_to_instant(local)
    }

    pub(crate) fn instant_to_local(&self, instant: Timestamp) -> Result<Timestamp, TemporalError> {
        if !instant.is_finite() {
            return Ok(instant);
        }
        self.zone_rules()?.instant_to_local(instant)
    }

    /// The rules of the session `TimeZone`.
    pub(crate) fn zone_rules(&self) -> Result<ZoneRules, TemporalError> {
        match &self.time_zone {
            SessionTimeZone::Fixed(offset) => Ok(ZoneRules::Fixed(*offset)),
            SessionTimeZone::Named(zone) => ZoneRules::named(zone)
                .ok_or_else(|| TemporalError::NamedTimeZone { zone: zone.clone() }),
        }
    }

    /// The local calendar date of an instant, as `PostgreSQL`'s `timestamptz_date`: it may lie
    /// past the end of the `timestamp` range that the instant's wall-clock time must fit.
    pub(crate) fn instant_to_local_date(&self, instant: Timestamp) -> Result<Date, TemporalError> {
        let out_of_range = || TemporalError::OutOfRange {
            ty: SqlType::Date,
            input: instant.display_utc().to_string(),
        };
        let utc_date = instant.date().ok_or_else(out_of_range)?;
        if !instant.is_finite() {
            return Ok(utc_date);
        }
        let offset = self.zone_rules()?.offset_at_instant(instant.micros());
        let micros_into_utc_day = instant.micros().rem_euclid(MICROS_PER_DAY);
        let local_days_ahead =
            (micros_into_utc_day + offset.micros_east()).div_euclid(MICROS_PER_DAY);
        utc_date.checked_add_days(local_days_ahead).ok_or_else(out_of_range)
    }
}

impl SessionTimeZone {
    /// Reads a `[session] time_zone` value: a name that always means UTC (`UTC`, `GMT`, `Z`,
    /// `Zulu`, `Etc/UTC`, `Universal`, ...), an ISO 8601 offset east of UTC such as `+05:30`, a
    /// bare number of hours east of UTC such as `5.5`, or a zone `PostgreSQL` would accept: a
    /// name the bundled time-zone database knows or a POSIX `TZ` specification such as `UTC+05`
    /// (five hours WEST of UTC).
    #[must_use]
    pub fn from_setting(setting: &str) -> Option<Self> {
        let trimmed = setting.trim();
        if zones::is_utc_zone_name(&trimmed.to_ascii_lowercase()) {
            return Some(Self::Fixed(UtcOffset::UTC));
        }
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            let seconds_east = decimal_hours_in_seconds(trimmed)?;
            return Some(Self::Fixed(UtcOffset::from_seconds_east(seconds_east)));
        }
        if !trimmed.starts_with(['+', '-']) {
            return ZoneRules::named(trimmed)
                .filter(reads_2000_on_a_whole_minute)
                .map(|_| Self::Named(trimmed.to_owned()));
        }
        let has_digits = trimmed.contains(|c: char| c.is_ascii_digit());
        let seconds_east = zones::parse_numeric_offset(trimmed).ok().filter(|_| has_digits)?;
        Some(Self::Fixed(UtcOffset::from_seconds_east(seconds_east)))
    }
}

// PostgreSQL's SET TimeZone (pg_tz_acceptable) rejects a zone name whose local time at
// 2000-01-01 00:00 UTC has nonzero seconds, taking it for a zone that counts leap seconds.
fn reads_2000_on_a_whole_minute(rules: &ZoneRules) -> bool {
    rules.offset_at_instant(0).seconds_east() % 60 == 0
}

// PostgreSQL's SET TimeZone reads a bare number as hours EAST of UTC (the SQL convention), while
// the POSIX zone `UTC+5` counts hours west. It reads the number with strtod and truncates the
// double `hours * 3600` to whole seconds, so `0.0002777778` is one second east. Like a POSIX
// offset, it must stay below 168 hours.
fn decimal_hours_in_seconds(text: &str) -> Option<i32> {
    const SECONDS_PER_HOUR: f64 = 3_600.0;
    const LIMIT_SECONDS: i64 = 168 * 3_600;
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let all_digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    let hours: f64 = text.parse().ok()?;
    let seconds = integral_f64_to_i64((hours * SECONDS_PER_HOUR).trunc())?;
    i32::try_from(seconds).ok().filter(|_| seconds < LIMIT_SECONDS)
}

impl DateOrder {
    #[must_use]
    pub fn from_setting(setting: &str) -> Option<Self> {
        match setting.trim().to_ascii_uppercase().as_str() {
            "MDY" => Some(Self::Mdy),
            "DMY" => Some(Self::Dmy),
            "YMD" => Some(Self::Ymd),
            _ => None,
        }
    }
}
