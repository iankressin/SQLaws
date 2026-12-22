use std::collections::BTreeSet;
use std::ops::Range;

use sqlws_ir::Timestamp;
use sqlws_ir::temporal::MICROS_PER_DAY;

use super::calendar::{add_months, month_index, month_start};
use super::rules::ZoneRules;
use super::units::Grid;

/// One stage of a date/time computation with constant arguments. It maps whole numbers to whole
/// numbers: days since 2000-01-01, or microseconds since then on a wall clock or in UTC.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Step {
    /// A date to its midnight.
    Midnight,
    /// A wall-clock time to its date.
    Day,
    LocalToInstant(ZoneRules),
    InstantToLocal(ZoneRules),
    AddMonths(i32),
    AddMicros(i128),
    Floor(Grid),
    /// An instant to the start of its hour or shorter unit on the wall clock, with the UTC offset
    /// in effect at the instant.
    FloorInZone {
        stride: i64,
        zone: ZoneRules,
    },
    /// Fails outside the finite timestamp range.
    CheckRange,
}

/// The points at which a truth value that starts FALSE changes along the line. A point listed
/// twice changes nothing.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Flips(BTreeSet<i64>);

impl Flips {
    pub(crate) fn toggle(&mut self, point: i64) {
        if !self.0.remove(&point) {
            self.0.insert(point);
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = i64> + '_ {
        self.0.iter().copied()
    }

    /// The flips of `step(x)`, given these flips of its result.
    pub(crate) fn before(&self, step: &Step) -> Self {
        let mut flips = Self::default();
        for point in self.iter().flat_map(|bound| step.reaching(bound).0) {
            flips.toggle(point);
        }
        flips
    }
}

impl FromIterator<i64> for Flips {
    fn from_iter<I: IntoIterator<Item = i64>>(points: I) -> Self {
        let mut flips = Self::default();
        points.into_iter().for_each(|point| flips.toggle(point));
        flips
    }
}

impl Step {
    /// The result for one value, unless it is out of range.
    pub(crate) fn apply(&self, value: i64) -> Option<i64> {
        match self {
            Self::Midnight => value.checked_mul(MICROS_PER_DAY),
            Self::Day => Some(value.div_euclid(MICROS_PER_DAY)),
            Self::LocalToInstant(zone) => {
                value.checked_sub(zone.offset_of_local(value).micros_east())
            }
            Self::InstantToLocal(zone) => {
                value.checked_add(zone.offset_at_instant(value).micros_east())
            }
            Self::AddMonths(months) => add_months(value.div_euclid(MICROS_PER_DAY), *months)
                .checked_mul(MICROS_PER_DAY)?
                .checked_add(value.rem_euclid(MICROS_PER_DAY)),
            Self::AddMicros(micros) => i64::try_from(i128::from(value) + micros).ok(),
            Self::Floor(grid) => grid.floor(value),
            Self::FloorInZone { stride, zone } => {
                let offset = zone.offset_at_instant(value).micros_east();
                clock_grid(*stride).floor(value.checked_add(offset)?)?.checked_sub(offset)
            }
            Self::CheckRange => finite_range().contains(&value).then_some(value),
        }
    }

    /// Where `apply(x) >= bound` changes as `x` grows. It is FALSE for the smallest `x` and TRUE
    /// for the largest.
    fn reaching(&self, bound: i64) -> Flips {
        match self {
            Self::Midnight => Flips::from_iter([ceiling_day(bound)]),
            Self::Day => Flips::from_iter([bound.saturating_mul(MICROS_PER_DAY)]),
            Self::LocalToInstant(zone) => pieces_reaching(
                around(bound, zone.widest_offset()),
                local_breakpoints(zone, bound),
                |start| bound.saturating_add(zone.offset_of_local(start).micros_east()),
            ),
            Self::InstantToLocal(zone) => {
                let window = around(bound, zone.widest_offset());
                pieces_reaching(window.clone(), transitions(zone, &window), |start| {
                    bound.saturating_sub(zone.offset_at_instant(start).micros_east())
                })
            }
            Self::AddMonths(months) => months_reaching(bound, *months),
            Self::AddMicros(micros) => {
                Flips::from_iter([saturated(i128::from(bound).saturating_sub(*micros))])
            }
            Self::Floor(grid) => Flips::from_iter([grid.ceiling(bound)]),
            Self::FloorInZone { stride, zone } => {
                let window = bound..bound.saturating_add(*stride);
                pieces_reaching(window.clone(), transitions(zone, &window), |start| {
                    let offset = zone.offset_at_instant(start).micros_east();
                    clock_grid(*stride).ceiling(bound.saturating_add(offset)).saturating_sub(offset)
                })
            }
            // PostgreSQL: a cross-type comparison puts a result past the finite range between
            // that range and the infinity on its side.
            Self::CheckRange => {
                let finite = finite_range();
                Flips::from_iter([bound.clamp(finite.start, finite.end)])
            }
        }
    }
}

const fn finite_range() -> Range<i64> {
    Timestamp::MIN.micros()..Timestamp::MAX.micros() + 1
}

const fn clock_grid(stride: i64) -> Grid {
    Grid::Micros { stride, origin: 0 }
}

fn saturated(value: i128) -> i64 {
    i64::try_from(value).unwrap_or(if value < 0 { i64::MIN } else { i64::MAX })
}

const fn ceiling_day(micros: i64) -> i64 {
    micros.div_euclid(MICROS_PER_DAY) + (micros.rem_euclid(MICROS_PER_DAY) != 0) as i64
}

/// The values at most `radius` away from `bound`.
const fn around(bound: i64, radius: i64) -> Range<i64> {
    bound.saturating_sub(radius)..bound.saturating_add(radius).saturating_add(1)
}

/// The flips of a function that stays below the bound before `window`, reaches it from the end of
/// `window` on, and in between adds one constant to its argument from each breakpoint to the
/// next. `reached_from(start)` is where the piece that begins at `start` would reach the bound.
fn pieces_reaching(
    window: Range<i64>,
    breakpoints: BTreeSet<i64>,
    reached_from: impl Fn(i64) -> i64,
) -> Flips {
    let inner =
        breakpoints.into_iter().filter(|point| window.start < *point && *point < window.end);
    let starts: Vec<i64> = std::iter::once(window.start).chain(inner).collect();
    let ends = starts.iter().copied().skip(1).chain([window.end]);
    let mut flips = Flips::from_iter([window.end]);
    for (start, end) in starts.iter().copied().zip(ends) {
        flips.toggle(reached_from(start).clamp(start, end));
        flips.toggle(end);
    }
    flips
}

fn transitions(zone: &ZoneRules, window: &Range<i64>) -> BTreeSet<i64> {
    let finite = finite_range();
    let clamped = |micros: i64| Timestamp::from_micros(micros.clamp(finite.start, finite.end - 1));
    let (Some(start), Some(end)) = (clamped(window.start), clamped(window.end)) else {
        return BTreeSet::new();
    };
    zone.transitions_between(start, end).into_iter().map(Timestamp::micros).collect()
}

// PostgreSQL: A forward transition skips the local times from `instant + offset before` up to
// `instant + offset after`, a backward one repeats them; PostgreSQL's DetermineTimeZoneOffset
// switches to the offset after the transition somewhere in that span, and since it only looks
// at the first transition later than the local time minus one day, also one day after the
// transition. So only transitions within twice the largest offset plus a day matter here.
fn local_breakpoints(zone: &ZoneRules, instant: i64) -> BTreeSet<i64> {
    let radius = zone.widest_offset().saturating_mul(2).saturating_add(MICROS_PER_DAY);
    let breakpoints = |transition: i64| {
        let offset = |instant: i64| zone.offset_at_instant(instant).micros_east();
        [
            transition.saturating_add(offset(transition.saturating_sub(1))),
            transition.saturating_add(offset(transition)),
            transition.saturating_add(MICROS_PER_DAY),
        ]
    };
    transitions(zone, &around(instant, radius)).into_iter().flat_map(breakpoints).collect()
}

/// Adding months keeps the time of day, but the last days of a long month all move to the last day
/// of a short one, where each of them runs through the same times again.
fn months_reaching(bound: i64, months: i32) -> Flips {
    let (day, time) = (bound.div_euclid(MICROS_PER_DAY), bound.rem_euclid(MICROS_PER_DAY));
    let month = month_index(day);
    let source = month - i64::from(months);
    let same_day = month_start(source) + day - month_start(month);
    let mut from = same_day.min(month_start(source + 1));
    let mut flips = Flips::default();
    while add_months(from, months) == day {
        flips.toggle(from.saturating_mul(MICROS_PER_DAY).saturating_add(time));
        from += 1;
        flips.toggle(from.saturating_mul(MICROS_PER_DAY));
    }
    flips.toggle(from.saturating_mul(MICROS_PER_DAY));
    flips
}
