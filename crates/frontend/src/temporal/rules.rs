use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use jiff::tz::{TimeZone, TimeZoneDatabase};
use sqlws_ir::temporal::{MICROS_PER_DAY, MICROS_PER_SECOND};
use sqlws_ir::{SqlType, TimeMap, TimeStep, Timestamp};

use super::TemporalError;
use super::posix;
use super::session::UtcOffset;
use super::zones::{self, ZoneAbbreviation};

/// IANA time zone database release bundled into sqlws through `jiff-tzdb`.
pub(crate) const TZDB_RELEASE: &str = "2026f";

const SECONDS_PER_DAY: i64 = 86_400;
const UNIX_SECONDS_AT_2000: i64 = 946_684_800;
// PostgreSQL: tz code extrapolates a zone past the end of its transition table by whole
// 400-year Gregorian cycles (146 097 days), so the rules of year Y also govern year Y + 400.
const SECONDS_PER_CYCLE: i64 = 146_097 * SECONDS_PER_DAY;
const CYCLES_FROM_2000_TO_WINDOW_END: i64 = 17;
const CYCLE_WINDOW_END: i64 =
    UNIX_SECONDS_AT_2000 + CYCLES_FROM_2000_TO_WINDOW_END * SECONDS_PER_CYCLE;
// PostgreSQL: past the last tabulated transition the rules of a zone repeat every year, and no
// table reaches this far, so a search that ends in 2400 has seen every rule.
const RULE_SEARCH_END: i64 = UNIX_SECONDS_AT_2000 + SECONDS_PER_CYCLE;
const LAST_SEARCHED_YEAR: i64 = RULE_SEARCH_END - 366 * SECONDS_PER_DAY;

static BUNDLED_TZDB: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);

/// The UTC-offset rules of one time zone: a fixed offset, or a zone from the bundled IANA
/// database or a POSIX `TZ` specification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ZoneRules {
    Fixed(UtcOffset),
    Named(TimeZone),
}

impl ZoneRules {
    /// The largest UTC offset, east or west, in microseconds, that `Named` rules take: `jiff`
    /// bounds every offset of its zones by 25:59:59.
    pub(crate) const MAX_NAMED_OFFSET_MICROS: i64 =
        jiff::tz::Offset::MAX.seconds() as i64 * MICROS_PER_SECOND;

    /// The largest UTC offset, east or west, in microseconds, that these rules take.
    pub(super) fn widest_offset(&self) -> i64 {
        match self {
            Self::Fixed(offset) => offset.micros_east().abs(),
            Self::Named(_) => Self::MAX_NAMED_OFFSET_MICROS,
        }
    }

    /// Resolves a zone name as `PostgreSQL`'s `pg_tzset` does: a name from the bundled database
    /// (case-insensitively), else a POSIX `TZ` specification such as `UTC+05` (five hours WEST
    /// of UTC) or `EST5EDT`.
    pub(crate) fn named(name: &str) -> Option<Self> {
        // PostgreSQL: tzload drops one leading colon (the POSIX `TZ=:name` form), but a
        // colon-prefixed name never falls back to a POSIX specification.
        let database_name = name.strip_prefix(':').unwrap_or(name);
        if let Some(zone) = BUNDLED_TZDB.get(database_name).ok().filter(|zone| !zone.is_unknown()) {
            return Some(Self::Named(zone));
        }
        posix::zone_rules(name)
    }

    /// Resolves the time zone argument of a function: an abbreviation, else a zone name.
    pub(crate) fn from_argument(name: &str) -> Option<Self> {
        match zones::abbreviation(&name.to_ascii_lowercase()) {
            Some(ZoneAbbreviation::Standard(seconds) | ZoneAbbreviation::Daylight(seconds)) => {
                Some(Self::Fixed(UtcOffset::from_seconds_east(seconds)))
            }
            Some(ZoneAbbreviation::Dynamic(zone)) => Self::named(zone),
            None => Self::named(name),
        }
    }

    /// The instant a local wall-clock time denotes, as `PostgreSQL` reads it: a time skipped by
    /// a forward transition or repeated by a backward one takes the later of its two instants.
    pub(crate) fn local_to_instant(&self, local: Timestamp) -> Result<Timestamp, TemporalError> {
        if !local.is_finite() {
            return Ok(local);
        }
        let offset = self.offset_of_local(local.micros());
        shift(local, -offset.micros_east(), SqlType::TimestampTz)
    }

    pub(crate) fn instant_to_local(&self, instant: Timestamp) -> Result<Timestamp, TemporalError> {
        if !instant.is_finite() {
            return Ok(instant);
        }
        let offset = self.offset_at_instant(instant.micros());
        shift(instant, offset.micros_east(), SqlType::Timestamp)
    }

    /// The instants in `start..=end` at which the zone's UTC offset changes, in order.
    pub(crate) fn transitions_between(&self, start: Timestamp, end: Timestamp) -> Vec<Timestamp> {
        let Self::Named(zone) = self else { return Vec::new() };
        let first = first_whole_second(start.micros().max(Timestamp::MIN.micros()));
        let last = unix_seconds(end.micros().min(Timestamp::MAX.micros()));
        offset_changes(zone, first, last)
            .into_iter()
            .filter_map(|seconds| Timestamp::from_micros(micros_since_2000(seconds)?))
            .collect()
    }

    /// What `step` gives for the UTC offset in effect at each instant, in microseconds east.
    /// `None` when that changes every year with daylight saving time, or when `step` gives none.
    pub(super) fn map_instants(&self, step: impl Fn(i64) -> Option<TimeStep>) -> Option<TimeMap> {
        let changes = self.searched_transitions().into_iter().collect();
        step_by_stretch(changes, |instant| step(self.offset_at_instant(instant).micros_east()))
    }

    /// Like [`Self::map_instants`], for the offset that each wall-clock time is read with.
    pub(super) fn map_local_times(
        &self,
        step: impl Fn(i64) -> Option<TimeStep>,
    ) -> Option<TimeMap> {
        let transitions = self.searched_transitions().into_iter();
        let changes = transitions.flat_map(|at| self.local_breakpoints(at)).collect();
        step_by_stretch(changes, |local| step(self.offset_of_local(local).micros_east()))
    }

    fn searched_transitions(&self) -> Vec<i64> {
        let Self::Named(zone) = self else { return Vec::new() };
        offset_changes(zone, unix_seconds(Timestamp::MIN.micros()), RULE_SEARCH_END)
            .into_iter()
            .filter_map(micros_since_2000)
            .collect()
    }

    /// The wall-clock times near `transition` at which the offset they are read with can change.
    // PostgreSQL: A forward transition skips the local times from `transition + offset before` up
    // to `transition + offset after`, a backward one repeats them; PostgreSQL's
    // DetermineTimeZoneOffset switches to the offset after the transition somewhere in that span,
    // and since it only looks at the first transition later than the local time minus one day,
    // also one day after the transition.
    pub(super) fn local_breakpoints(&self, transition: i64) -> [i64; 3] {
        let offset = |instant: i64| self.offset_at_instant(instant).micros_east();
        [
            transition.saturating_add(offset(transition.saturating_sub(1))),
            transition.saturating_add(offset(transition)),
            transition.saturating_add(MICROS_PER_DAY),
        ]
    }

    /// The UTC offset in effect at an instant given in microseconds since 2000-01-01 UTC.
    pub(super) fn offset_at_instant(&self, instant_micros: i64) -> UtcOffset {
        match self {
            Self::Fixed(offset) => *offset,
            Self::Named(zone) => named_offset_at(zone, unix_seconds(instant_micros)),
        }
    }

    /// The UTC offset `PostgreSQL` reads a local wall-clock time (microseconds since
    /// 2000-01-01 on the local clock) with.
    pub(crate) fn offset_of_local(&self, local_micros: i64) -> UtcOffset {
        match self {
            Self::Fixed(offset) => *offset,
            Self::Named(zone) => named_offset_of_local(zone, unix_seconds(local_micros)),
        }
    }

    /// The UTC offset `PostgreSQL` reads a local wall-clock time with when the literal carries
    /// an abbreviation (such as `MSK`) whose meaning the zone's history decides.
    pub(super) fn offset_of_local_abbreviation(
        &self,
        local_micros: i64,
        abbreviation: &str,
    ) -> UtcOffset {
        let zone_offset = self.offset_of_local(local_micros);
        let Self::Named(zone) = self else { return zone_offset };
        let instant = unix_seconds(local_micros) - i64::from(zone_offset.seconds_east());
        abbreviation_offset(zone, instant, &abbreviation.to_ascii_uppercase())
            .unwrap_or(zone_offset)
    }
}

fn step_by_stretch(
    changes: BTreeSet<i64>,
    step_at: impl Fn(i64) -> Option<TimeStep>,
) -> Option<TimeMap> {
    let first = step_at(Timestamp::MIN.micros())?;
    let mut later = BTreeMap::new();
    let mut current = first;
    for change in changes {
        let step = step_at(change)?;
        if step != current {
            later.insert(Timestamp::from_micros(change)?, step);
            current = step;
        }
    }
    let settles = later
        .keys()
        .next_back()
        .is_none_or(|last| unix_seconds(last.micros()) < LAST_SEARCHED_YEAR);
    settles.then_some(TimeMap { first, later })
}

fn shift(value: Timestamp, delta: i64, ty: SqlType) -> Result<Timestamp, TemporalError> {
    value
        .checked_add_micros(delta)
        .ok_or_else(|| TemporalError::OutOfRange { ty, input: value.to_string() })
}

fn unix_seconds(micros_since_2000: i64) -> i64 {
    micros_since_2000.div_euclid(MICROS_PER_SECOND) + UNIX_SECONDS_AT_2000
}

fn first_whole_second(micros_since_2000: i64) -> i64 {
    let floor = unix_seconds(micros_since_2000);
    if micros_since_2000.rem_euclid(MICROS_PER_SECOND) == 0 { floor } else { floor + 1 }
}

fn micros_since_2000(unix_seconds: i64) -> Option<i64> {
    (unix_seconds - UNIX_SECONDS_AT_2000).checked_mul(MICROS_PER_SECOND)
}

/// Moves a Unix time past the cycle window back by whole 400-year cycles, returning the moved
/// time and the distance it was moved.
const fn into_cycle_window(unix_seconds: i64) -> (i64, i64) {
    if unix_seconds < CYCLE_WINDOW_END {
        return (unix_seconds, 0);
    }
    let cycles = (unix_seconds - CYCLE_WINDOW_END) / SECONDS_PER_CYCLE + 1;
    let distance = cycles * SECONDS_PER_CYCLE;
    (unix_seconds - distance, distance)
}

fn jiff_timestamp(unix_seconds: i64) -> Option<jiff::Timestamp> {
    jiff::Timestamp::from_second(unix_seconds).ok()
}

fn named_offset_at(zone: &TimeZone, unix_seconds: i64) -> UtcOffset {
    let (moved, _) = into_cycle_window(unix_seconds);
    let seconds_east = jiff_timestamp(moved).map_or(0, |instant| zone.to_offset(instant).seconds());
    UtcOffset::from_seconds_east(seconds_east)
}

// PostgreSQL: DetermineTimeZoneOffset reads a wall-clock time against the first transition
// after that wall-clock reading minus one day taken as UTC. When the reading maps to an
// instant before the transition under one offset and after it under the other (a skipped or a
// repeated time), it takes the later of the two instants.
fn named_offset_of_local(zone: &TimeZone, local_seconds: i64) -> UtcOffset {
    let (local, _) = into_cycle_window(local_seconds);
    let Some(day_before) = jiff_timestamp(local - SECONDS_PER_DAY) else { return UtcOffset::UTC };
    let before = zone.to_offset(day_before).seconds();
    let Some(transition) = zone.following(day_before).next() else {
        return UtcOffset::from_seconds_east(before);
    };
    let boundary = transition.timestamp().as_second();
    let after = transition.offset().seconds();
    let instant_before = local - i64::from(before);
    let instant_after = local - i64::from(after);
    let reads_before = match (instant_before < boundary, instant_after < boundary) {
        (true, true) => true,
        (false, false) => false,
        (true, false) | (false, true) => instant_before > instant_after,
    };
    UtcOffset::from_seconds_east(if reads_before { before } else { after })
}

// PostgreSQL: DetermineTimeZoneAbbrevOffset gives an abbreviation the offset of the latest
// transition at or before the instant that used it, else of the earliest one after; an
// abbreviation the zone never used leaves the zone's own offset.
fn abbreviation_offset(zone: &TimeZone, instant: i64, abbreviation: &str) -> Option<UtcOffset> {
    let cutoff = instant.min(RULE_SEARCH_END);
    let named =
        |transition: &jiff::tz::TimeZoneTransition<'_>| transition.abbreviation() == abbreviation;
    let latest = jiff_timestamp(cutoff + 1).and_then(|after| zone.preceding(after).find(named));
    let found = latest.or_else(|| {
        let from = jiff_timestamp(cutoff)?;
        zone.following(from)
            .take_while(|transition| transition.timestamp().as_second() <= RULE_SEARCH_END)
            .find(named)
    })?;
    Some(UtcOffset::from_seconds_east(found.offset().seconds()))
}

/// The Unix times in `first..=last` at which the zone's offset changes.
fn offset_changes(zone: &TimeZone, first: i64, last: i64) -> Vec<i64> {
    let mut changes = Vec::new();
    let mut from = first;
    while from <= last {
        let (moved_from, distance) = into_cycle_window(from);
        let window_last = (CYCLE_WINDOW_END - 1).min(last - distance);
        changes.extend(
            window_offset_changes(zone, moved_from, window_last).map(|moved| moved + distance),
        );
        from = window_last + distance + 1;
    }
    changes
}

fn window_offset_changes(zone: &TimeZone, first: i64, last: i64) -> impl Iterator<Item = i64> + '_ {
    jiff_timestamp(first - 1)
        .into_iter()
        .flat_map(|start| zone.following(start))
        .map(|transition| (transition.timestamp().as_second(), transition.offset()))
        .take_while(move |(seconds, _)| *seconds <= last)
        .filter(|(seconds, offset)| {
            jiff_timestamp(seconds - 1).is_some_and(|instant| zone.to_offset(instant) != *offset)
        })
        .map(|(seconds, _)| seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temporal::{SessionSettings, parse_timestamptz};

    fn utc(literal: &str) -> Timestamp {
        parse_timestamptz(literal, &SessionSettings::default()).unwrap()
    }

    #[test]
    fn transitions_are_the_offset_changes_in_order() {
        let new_york = ZoneRules::named("America/New_York").unwrap();
        let in_2026 =
            new_york.transitions_between(utc("2026-01-01 00:00+00"), utc("2026-12-31 00:00+00"));
        assert_eq!(in_2026, [utc("2026-03-08 07:00+00"), utc("2026-11-01 06:00+00")]);
        let far = new_york
            .transitions_between(utc("100000-01-01 00:00+00"), utc("100001-01-01 00:00+00"));
        let local: Vec<Timestamp> =
            far.iter().map(|instant| new_york.instant_to_local(*instant).unwrap()).collect();
        assert_eq!(local, [utc("100000-03-12 03:00+00"), utc("100000-11-05 01:00+00")]);
        let edge = new_york.transitions_between(in_2026[0], in_2026[0]);
        assert_eq!(edge, [in_2026[0]]);
        let fixed = ZoneRules::Fixed(UtcOffset::from_seconds_east(3600));
        assert!(fixed.transitions_between(Timestamp::MIN, Timestamp::MAX).is_empty());
    }

    #[test]
    fn instants_read_back_on_the_local_clock() {
        let kathmandu = ZoneRules::named("asia/kathmandu").unwrap();
        let local = kathmandu.instant_to_local(utc("2026-06-01 00:00+00")).unwrap();
        assert_eq!(local, utc("2026-06-01 05:45+00"));
        assert_eq!(kathmandu.local_to_instant(local), Ok(utc("2026-06-01 00:00+00")));
        assert_eq!(kathmandu.instant_to_local(Timestamp::INFINITY), Ok(Timestamp::INFINITY));
        let overflow = kathmandu.instant_to_local(Timestamp::MAX);
        assert!(matches!(overflow, Err(TemporalError::OutOfRange { ty: SqlType::Timestamp, .. })));
    }

    #[test]
    fn infinities_convert_to_themselves_in_every_zone() {
        let zones = ["America/New_York", "EST5EDT", "UTC+167"].map(ZoneRules::named);
        let fixed = ZoneRules::Fixed(UtcOffset::from_seconds_east(-36_000));
        for rules in zones.into_iter().map(Option::unwrap).chain([fixed]) {
            for infinity in [Timestamp::INFINITY, Timestamp::NEG_INFINITY] {
                assert_eq!(rules.local_to_instant(infinity), Ok(infinity), "{rules:?}");
                assert_eq!(rules.instant_to_local(infinity), Ok(infinity), "{rules:?}");
            }
        }
    }
}
