use std::cmp::Ordering;

use sqlws_ir::temporal::MICROS_PER_SECOND;
use sqlws_ir::{BinaryOp, Date, ScalarExpression, Timestamp};

use crate::temporal::{Flips, Step};

use super::operators::ComparisonOp;
use super::range::{ConstRange, RangeBound, containment};
use super::rewrite::fold;
use super::temporal::{TemporalType, TemporalValue};

/// The values of a date/time column `c` for which `PostgreSQL` finds `f(c) OP bound` true, where
/// `f` is a chain of steps, as maximal intervals of one integer line on which every value of the
/// column's type has an ordinal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Preimage {
    ty: TemporalType,
    intervals: Vec<Interval>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Interval {
    first: i64,
    last: i64,
}

impl Preimage {
    // PostgreSQL: every step maps `infinity` and `-infinity` to themselves.
    pub(super) fn of(
        column: TemporalType,
        steps: &[Step],
        op: ComparisonOp,
        bound: TemporalValue,
    ) -> Self {
        let (lowest, highest) = (column.neg_infinity_ordinal(), column.infinity_ordinal());
        let target = bound.finite_count().map(|count| flips_at(op, count)).unwrap_or_default();
        let flips = steps.iter().rev().fold(target, |flips, step| flips.before(step));
        let at_infinity = |value: TemporalValue| op.holds(value.cmp(&bound));
        let is_negative_infinity = bound == bound.ty().neg_infinity();
        let smallest = if is_negative_infinity { Ordering::Greater } else { Ordering::Less };
        let mut line = Line::default();
        line.set_from(lowest, at_infinity(bound.ty().neg_infinity()));
        line.set_from(lowest + 1, op.holds(smallest));
        for point in flips.iter().take_while(|point| *point < highest) {
            line.flip_from(point.max(lowest + 1));
        }
        line.set_from(highest, at_infinity(bound.ty().infinity()));
        Self { ty: column, intervals: line.intervals(highest) }
    }

    /// Whether `column OP bound` selects exactly these values.
    pub(super) fn matches_comparison(&self, op: ComparisonOp, bound: TemporalValue) -> bool {
        *self == Self::of(self.ty, &[], op, bound)
    }

    /// A predicate over `column` that is TRUE exactly for these values, FALSE for every other
    /// value and NULL for NULL: a disjunction of interval comparisons, or a conjunction of `<>`
    /// when only isolated values are excluded.
    pub(super) fn predicate(&self, column: &ScalarExpression) -> ScalarExpression {
        let atom =
            |op: ComparisonOp, ordinal| op.apply(column.clone(), self.ty.value_at(ordinal).expr());
        let in_range = |range| containment(column.clone(), range, self.ty);
        if let Some(excluded) = self.excluded_points() {
            let inequalities = excluded.into_iter().map(|point| atom(ComparisonOp::Neq, point));
            let unbounded = ConstRange::Bounded { lower: None, upper: None };
            return fold(BinaryOp::And, inequalities).unwrap_or_else(|| in_range(unbounded));
        }
        let members = self.intervals.iter().map(|interval| {
            let Interval { first, last } = *interval;
            if first == last {
                return atom(ComparisonOp::Eq, first);
            }
            let lower =
                (first > self.ty.neg_infinity_ordinal()).then(|| self.ty.lower_bound(first));
            let upper = (last < self.ty.infinity_ordinal()).then(|| self.ty.upper_bound(last));
            in_range(ConstRange::Bounded { lower, upper })
        });
        fold(BinaryOp::Or, members).unwrap_or_else(|| in_range(ConstRange::Empty))
    }

    /// The values outside these intervals when each of them is isolated.
    fn excluded_points(&self) -> Option<Vec<i64>> {
        let mut excluded = Vec::new();
        let mut next_uncovered = self.ty.neg_infinity_ordinal();
        let past_infinity = self.ty.infinity_ordinal() + 1;
        let end = Interval { first: past_infinity, last: past_infinity };
        for interval in self.intervals.iter().copied().chain([end]) {
            match interval.first.saturating_sub(next_uncovered) {
                0 => {}
                1 => excluded.push(next_uncovered),
                _ => return None,
            }
            next_uncovered = interval.last.saturating_add(1);
        }
        Some(excluded)
    }
}

/// Where `x OP count` changes as `x` grows.
fn flips_at(op: ComparisonOp, count: i64) -> Flips {
    let next = count.saturating_add(1);
    match op {
        ComparisonOp::Lt | ComparisonOp::Gte => Flips::from_iter([count]),
        ComparisonOp::Lte | ComparisonOp::Gt => Flips::from_iter([next]),
        ComparisonOp::Eq | ComparisonOp::Neq => Flips::from_iter([count, next]),
    }
}

/// A set of ordinals built from left to right.
#[derive(Debug, Default)]
struct Line {
    flips: Flips,
    is_inside: bool,
}

impl Line {
    fn flip_from(&mut self, ordinal: i64) {
        self.flips.toggle(ordinal);
        self.is_inside = !self.is_inside;
    }

    fn set_from(&mut self, ordinal: i64, is_inside: bool) {
        if self.is_inside != is_inside {
            self.flip_from(ordinal);
        }
    }

    fn intervals(mut self, last: i64) -> Vec<Interval> {
        self.set_from(last + 1, false);
        let firsts = self.flips.iter().step_by(2);
        let ends = self.flips.iter().skip(1).step_by(2);
        firsts.zip(ends).map(|(first, end)| Interval { first, last: end - 1 }).collect()
    }
}

/// The values of one temporal type laid out on one integer line: finite values keep their days
/// or microseconds, `-infinity` sits just below the finite range and `infinity` just above it.
impl TemporalType {
    fn finite_ordinals(self) -> (i64, i64) {
        match self {
            Self::Date => (i64::from(Date::MIN.days()), i64::from(Date::MAX.days())),
            Self::Timestamp | Self::TimestampTz => {
                (Timestamp::MIN.micros(), Timestamp::MAX.micros())
            }
        }
    }

    fn neg_infinity_ordinal(self) -> i64 {
        self.finite_ordinals().0 - 1
    }

    fn infinity_ordinal(self) -> i64 {
        self.finite_ordinals().1 + 1
    }

    fn value_at(self, ordinal: i64) -> TemporalValue {
        if ordinal <= self.neg_infinity_ordinal() {
            return self.neg_infinity();
        }
        self.finite_value(ordinal).unwrap_or_else(|| self.infinity())
    }

    /// The bound that starts an interval, written as a whole second or date where one fits.
    fn lower_bound(self, first: i64) -> RangeBound {
        let before = first - 1;
        let exclusive = before == self.neg_infinity_ordinal()
            || (self.is_whole_second(before) && !self.is_whole_second(first));
        let ordinal = if exclusive { before } else { first };
        RangeBound { value: self.value_at(ordinal), inclusive: !exclusive }
    }

    fn upper_bound(self, last: i64) -> RangeBound {
        let after = last + 1;
        let inclusive = after != self.infinity_ordinal() && self.is_whole_second(last);
        let ordinal = if inclusive { last } else { after };
        RangeBound { value: self.value_at(ordinal), inclusive }
    }

    const fn is_whole_second(self, ordinal: i64) -> bool {
        match self {
            Self::Date => true,
            Self::Timestamp | Self::TimestampTz => ordinal % MICROS_PER_SECOND == 0,
        }
    }
}

#[cfg(test)]
const OPS: [ComparisonOp; 6] = {
    use ComparisonOp::{Eq, Gt, Gte, Lt, Lte, Neq};
    [Eq, Neq, Lt, Lte, Gt, Gte]
};

/// Whether a predicate built by [`Preimage::predicate`] or a plain comparison holds for `value`.
#[cfg(test)]
pub(super) fn holds(predicate: &ScalarExpression, value: TemporalValue) -> bool {
    use BinaryOp::{
        Add, And, Coalesce, Eq, Gt, Gte, ILike, Like, Lt, Lte, Mul, Neq, Or, Sub, TextBefore, When,
    };
    let ScalarExpression::Binary { op, left, right } = predicate else {
        panic!("unexpected predicate {predicate}");
    };
    match op {
        And => holds(left, value) && holds(right, value),
        Or => holds(left, value) || holds(right, value),
        Eq | Neq | Lt | Lte | Gt | Gte | TextBefore | Like | ILike | Add | Sub | Mul | Coalesce
        | When => {
            let ScalarExpression::Literal(literal) = right.as_ref() else {
                panic!("unexpected comparison {predicate}");
            };
            let bound = TemporalValue::from_literal(literal).expect("temporal literal");
            let op = OPS.into_iter().find(|cmp| cmp.binary_op() == *op).expect("comparison");
            op.holds(value.cmp(&bound))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;
    use std::collections::BTreeSet;

    use sqlws_ir::temporal::{MICROS_PER_DAY, MICROS_PER_SECOND};
    use sqlws_ir::{
        CivilDate, CivilTime, ColumnName, ColumnRef, Date, ScalarExpression, Timestamp,
    };

    use super::{OPS, Preimage, holds};
    use crate::lower::compare::comparison_bound;
    use crate::lower::computed::{shift_steps, trunc_steps};
    use crate::lower::operators::ComparisonOp;
    use crate::lower::temporal::{Placement, TemporalType, TemporalValue, conversion_steps};
    use crate::temporal::{
        Grid, Interval, SessionSettings, SessionTimeZone, Step, TimeUnit, UtcOffset, ZoneRules,
    };

    const MICROS_PER_MINUTE: i64 = 60 * MICROS_PER_SECOND;
    const MICROS_PER_HOUR: i64 = 60 * MICROS_PER_MINUTE;
    const LARGE_OFFSET_DAYLIGHT_ZONES: [&str; 3] =
        ["AAA24:59BBB-24:59", "AAA-24:59BBB24:59", "AAA-23:59BBB"];
    const FIXED_POSIX_ZONES: [&str; 4] = ["UTC+167", "UTC-167", "UTC+167:59:60", "UTC+05"];

    fn session(zone: &str) -> SessionSettings {
        SessionSettings { time_zone: SessionTimeZone::Named(zone.into()), ..Default::default() }
    }

    fn utc(year: i32, month: u8, day: u8) -> Timestamp {
        let midnight = CivilTime { hour: 0, minute: 0, second: 0, microsecond: 0 };
        Timestamp::from_civil(CivilDate::new(year, month, day), midnight).expect("valid date")
    }

    fn column() -> ScalarExpression {
        ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new("c")))
    }

    fn converted(
        ty: TemporalType,
        op: ComparisonOp,
        instant: Timestamp,
        session: &SessionSettings,
    ) -> Preimage {
        let steps = conversion_steps(ty, TemporalType::TimestampTz, session).expect("known zone");
        Preimage::of(ty, &steps, op, TemporalValue::TimestampTz(instant))
    }

    fn shifted(
        ty: TemporalType,
        op: ComparisonOp,
        instant: Timestamp,
        session: &SessionSettings,
    ) -> (ComparisonOp, TemporalValue) {
        let placement = TemporalValue::TimestampTz(instant).place_in(ty, session).expect("placed");
        comparison_bound(op, placement)
    }

    fn lowered(
        ty: TemporalType,
        op: ComparisonOp,
        instant: Timestamp,
        session: &SessionSettings,
    ) -> ScalarExpression {
        let (bound_op, bound) = shifted(ty, op, instant, session);
        let exact = converted(ty, op, instant, session);
        if exact.matches_comparison(bound_op, bound) {
            return bound_op.apply(column(), bound.expr());
        }
        exact.predicate(&column())
    }

    fn transitions(rules: &ZoneRules, from: Timestamp, to: Timestamp) -> Vec<(i64, i64, i64)> {
        let local = |instant: Timestamp| rules.instant_to_local(instant).expect("local").micros();
        rules
            .transitions_between(from, to)
            .into_iter()
            .map(|transition| {
                let before = transition.checked_add_micros(-1).expect("finite");
                let offset_before = local(before) - before.micros();
                (transition.micros(), offset_before, local(transition) - transition.micros())
            })
            .collect()
    }

    fn probed_instants(rules: &ZoneRules, from: Timestamp, to: Timestamp) -> Vec<Timestamp> {
        let mut instants = BTreeSet::new();
        for (transition, before, after) in transitions(rules, from, to) {
            let width = (after - before).abs();
            let distances = [0, width, 60 * MICROS_PER_MINUTE, MICROS_PER_DAY];
            let deltas = distances.into_iter().flat_map(|distance| [distance, -distance]);
            instants.extend(
                deltas.flat_map(|delta| [-1, 0, 1].map(|nudge| transition + delta + nudge)),
            );
        }
        instants.into_iter().filter_map(Timestamp::from_micros).collect()
    }

    fn probed_locals(rules: &ZoneRules, instant: Timestamp) -> Vec<TemporalValue> {
        let x = instant.micros();
        let at_micros = |micros| Timestamp::from_micros(micros).expect("in range");
        let near = transitions(
            rules,
            at_micros(x - 4 * MICROS_PER_DAY),
            at_micros(x + 4 * MICROS_PER_DAY),
        );
        let local_instant = rules.instant_to_local(instant).expect("local").micros();
        let mut edges = vec![x, local_instant, x - 26 * MICROS_PER_HOUR, x + 26 * MICROS_PER_HOUR];
        for (transition, before, after) in near {
            edges.extend([transition + before, transition + after, transition + MICROS_PER_DAY]);
            edges.extend([x + before, x + after]);
        }
        let mut locals: BTreeSet<i64> =
            edges.iter().flat_map(|edge| [edge - 2, edge - 1, *edge, edge + 1]).collect();
        let step = 47 * MICROS_PER_MINUTE + 13;
        locals.extend((-150..=150).map(|index| x + index * step));
        locals.extend([i64::MIN, Timestamp::MIN.micros(), Timestamp::MAX.micros(), i64::MAX]);
        locals.into_iter().map(|local| TemporalValue::Timestamp(at_micros(local))).collect()
    }

    fn probed_dates(instant: Timestamp) -> Vec<TemporalValue> {
        let day = instant.date().expect("date").days();
        let mut dates: Vec<Date> =
            (day - 9..=day + 9).map(|days| Date::from_days(days).expect("date")).collect();
        dates.extend([Date::NEG_INFINITY, Date::MIN, Date::MAX, Date::INFINITY]);
        dates.into_iter().map(TemporalValue::Date).collect()
    }

    /// Asserts that `c OP instant` lowers, for every `OP`, to a predicate that holds for exactly
    /// the probed values of `ty` that compare with `instant` as `OP` in the session zone.
    fn assert_lowering_matches(
        session: &SessionSettings,
        rules: &ZoneRules,
        ty: TemporalType,
        instant: Timestamp,
    ) {
        let values = match ty {
            TemporalType::Date => probed_dates(instant),
            TemporalType::Timestamp => probed_locals(rules, instant),
            TemporalType::TimestampTz => panic!("a timestamptz column compares without a preimage"),
        };
        let as_instant = |value: &TemporalValue| match value
            .place_in(TemporalType::TimestampTz, session)
            .expect("placed")
        {
            Placement::Exact(value) => value.cmp(&TemporalValue::TimestampTz(instant)),
            Placement::Between { below, .. } if below >= TemporalValue::TimestampTz(instant) => {
                Ordering::Greater
            }
            Placement::Between { .. } => Ordering::Less,
        };
        let orderings: Vec<_> = values.iter().map(as_instant).collect();
        for op in OPS {
            let predicate = lowered(ty, op, instant, session);
            for (value, ordering) in values.iter().zip(&orderings) {
                assert_eq!(
                    holds(&predicate, *value),
                    op.holds(*ordering),
                    "{:?}: c {op:?} {} lowered to {predicate}, at c = {value:?}",
                    session.time_zone,
                    instant.display_utc()
                );
            }
        }
    }

    fn assert_transitions(zone: &str, ty: TemporalType, from: Timestamp, to: Timestamp) {
        let session = session(zone);
        let rules = session.zone_rules().expect("bundled zone");
        let instants = probed_instants(&rules, from, to);
        assert!(!instants.is_empty(), "{zone} has no transitions in range");
        for instant in instants {
            assert_lowering_matches(&session, &rules, ty, instant);
        }
    }

    const SHIFTS: [&str; 8] = [
        "1 month",
        "-1 month",
        "1 year 1 day",
        "1 day",
        "-1 day",
        "24 hours",
        "-3 months 2 days -90 minutes",
        "1 month -30 days",
    ];
    const BINS: [(&str, &str); 3] =
        [("7 hours", "2000-01-01"), ("1 day", "2030-01-01 00:00:01"), ("61 seconds", "2026-03-08")];

    /// Computations from `ty`, each with the type of its result.
    fn computations(ty: TemporalType, session: &SessionSettings) -> Vec<(TemporalType, Vec<Step>)> {
        let widened = ty.max(TemporalType::Timestamp);
        let from_source =
            |steps: Vec<Step>| [conversion_steps(ty, widened, session).unwrap(), steps].concat();
        let shifts = SHIFTS.map(|text| {
            let interval = Interval::parse(text, None).expect("interval");
            shift_steps(widened, interval, session).expect("known zone")
        });
        let units = [TimeUnit::Minute, TimeUnit::Hour, TimeUnit::Day, TimeUnit::Week]
            .into_iter()
            .chain([TimeUnit::Month, TimeUnit::Quarter, TimeUnit::Decade, TimeUnit::Millennium]);
        let truncated = units.map(|unit| {
            if widened == TemporalType::Timestamp {
                return vec![Step::Floor(unit.grid()), Step::CheckRange];
            }
            trunc_steps(unit, session.zone_rules().expect("known zone"))
        });
        let binned = BINS.map(|(stride, origin)| {
            let stride = Interval::parse(stride, None).expect("interval");
            let stride = i64::from(stride.days) * MICROS_PER_DAY + stride.micros;
            let origin = TemporalValue::parse(widened, origin, session).expect("origin");
            let origin = origin.finite_count().expect("finite");
            vec![Step::Floor(Grid::Micros { stride, origin }), Step::CheckRange]
        });
        let mut chains: Vec<_> =
            shifts.into_iter().chain(truncated).chain(binned).map(from_source).collect();
        let first_shift = chains.first().cloned().expect("a shift");
        chains.push(
            [first_shift, trunc_steps(TimeUnit::Day, session.zone_rules().unwrap())].concat(),
        );
        let mut computations: Vec<_> = chains.into_iter().map(|steps| (widened, steps)).collect();
        for target in [TemporalType::Date, TemporalType::Timestamp, TemporalType::TimestampTz] {
            computations.push((target, conversion_steps(ty, target, session).expect("known zone")));
        }
        computations
    }

    fn sources(ty: TemporalType, session: &SessionSettings, year: i32) -> Vec<TemporalValue> {
        let rules = session.zone_rules().expect("known zone");
        let transitions = rules.transitions_between(utc(year, 1, 1), utc(year + 1, 1, 1));
        let month_ends = (28..=31).map(|day| utc(2024, 1, day)).chain([utc(2025, 2, 28)]);
        let instants = transitions.into_iter().chain(month_ends).chain([utc(1999, 12, 31)]);
        let nudged = instants.flat_map(|instant| {
            [-MICROS_PER_DAY, -1, 0, 30 * MICROS_PER_MINUTE]
                .map(|nudge| instant.checked_add_micros(nudge).expect("in range"))
        });
        nudged
            .map(|instant| TemporalValue::TimestampTz(instant).cast(ty, session).expect("in range"))
            .chain([ty.neg_infinity(), ty.infinity()])
            .collect()
    }

    /// The results of the computation at `sources`, and the values right after them.
    fn bounds(
        (result, steps): &(TemporalType, Vec<Step>),
        sources: &[TemporalValue],
    ) -> Vec<TemporalValue> {
        let results =
            sources.iter().map(|source| source.through(steps, *result).expect("in range"));
        let with_next = results.flat_map(|bound| {
            let after = bound.finite_count().and_then(|count| result.finite_value(count + 1));
            [Some(bound), after]
        });
        with_next.flatten().collect()
    }

    /// Asserts that the preimage of `computed OP bound` holds exactly where evaluating the
    /// computation says so, at both sides of every edge of the preimage and at `sources`.
    fn assert_preimages_are_exact(
        ty: TemporalType,
        computation: &(TemporalType, Vec<Step>),
        sources: &[TemporalValue],
        zone: &str,
    ) {
        let (result, steps) = computation;
        let bounds = bounds(computation, sources).into_iter();
        for (bound, op) in bounds.flat_map(|bound| OPS.map(|op| (bound, op))) {
            let preimage = Preimage::of(ty, steps, op, bound);
            let predicate = preimage.predicate(&column());
            let edges = preimage.intervals.iter().flat_map(|interval| {
                [interval.first - 1, interval.first, interval.last, interval.last + 1]
            });
            let values = edges.map(|ordinal| ty.value_at(ordinal)).chain(sources.iter().copied());
            for (value, computed) in
                values.filter_map(|value| Some((value, value.through(steps, *result).ok()?)))
            {
                assert_eq!(
                    holds(&predicate, value),
                    op.holds(computed.cmp(&bound)),
                    "{zone}: {steps:?} {op:?} {bound:?} lowered to {predicate}, at {value:?}"
                );
            }
        }
    }

    fn assert_computations(zone: &str, year: i32) {
        let session = session(zone);
        for ty in [TemporalType::Date, TemporalType::Timestamp, TemporalType::TimestampTz] {
            let sources = sources(ty, &session, year);
            for computation in computations(ty, &session) {
                assert_preimages_are_exact(ty, &computation, &sources, zone);
            }
        }
    }

    #[test]
    fn computed_preimages_match_evaluation_without_daylight_saving() {
        assert_computations("UTC", 2026);
        assert_computations("Asia/Kathmandu", 1986);
    }

    #[test]
    fn computed_preimages_match_evaluation_where_an_hour_is_skipped_at_night() {
        assert_computations("America/New_York", 2026);
    }

    #[test]
    fn computed_preimages_match_evaluation_where_midnight_is_skipped() {
        assert_computations("America/Sao_Paulo", 2018);
    }

    #[test]
    fn computed_preimages_match_evaluation_where_half_an_hour_is_skipped() {
        assert_computations("Australia/Lord_Howe", 2026);
    }

    #[test]
    fn computed_preimages_match_evaluation_where_a_whole_day_is_skipped() {
        assert_computations("Pacific/Apia", 2011);
    }

    #[test]
    fn timestamp_preimages_match_the_conversion_around_transitions() {
        let ty = TemporalType::Timestamp;
        let zones_over_2026 = ["America/New_York", "Australia/Lord_Howe", "Europe/Dublin"];
        for zone in zones_over_2026.into_iter().chain(LARGE_OFFSET_DAYLIGHT_ZONES) {
            assert_transitions(zone, ty, utc(2026, 1, 1), utc(2027, 1, 1));
        }
        assert_transitions("America/Sao_Paulo", ty, utc(2018, 10, 1), utc(2019, 3, 1));
        assert_transitions("Pacific/Apia", ty, utc(2011, 9, 1), utc(2012, 1, 1));
        assert_transitions("Europe/Moscow", ty, utc(2011, 3, 1), utc(2011, 4, 1));
        assert_transitions("Europe/Moscow", ty, utc(2014, 10, 1), utc(2014, 11, 1));
        assert_transitions("Asia/Kathmandu", ty, utc(1985, 1, 1), utc(1987, 1, 1));
    }

    #[test]
    fn date_preimages_match_the_conversion_around_transitions() {
        let ty = TemporalType::Date;
        let zones_over_2026 = ["America/Santiago", "America/New_York", "America/Havana"];
        for zone in zones_over_2026.into_iter().chain(LARGE_OFFSET_DAYLIGHT_ZONES) {
            assert_transitions(zone, ty, utc(2026, 1, 1), utc(2027, 1, 1));
        }
        assert_transitions("America/Sao_Paulo", ty, utc(2018, 10, 1), utc(2019, 3, 1));
        assert_transitions("Pacific/Apia", ty, utc(2011, 9, 1), utc(2012, 1, 1));
    }

    #[test]
    fn zone_names_with_one_offset_compare_through_the_shift() {
        let midnight = utc(2026, 1, 1);
        let after = |micros: i64| midnight.checked_add_micros(micros).expect("finite");
        let week_later = 6 * MICROS_PER_DAY + 23 * MICROS_PER_HOUR;
        let instants = [0, week_later, week_later + 1, week_later - MICROS_PER_HOUR].map(after);
        for zone in FIXED_POSIX_ZONES {
            let session = session(zone);
            let rules = session.zone_rules().expect("known zone");
            for instant in instants {
                assert_lowering_matches(&session, &rules, TemporalType::Date, instant);
                assert_lowering_matches(&session, &rules, TemporalType::Timestamp, instant);
            }
        }
    }

    #[test]
    fn fixed_offset_sessions_keep_the_shifted_comparison() {
        let one_hour_east = SessionTimeZone::Fixed(UtcOffset::from_seconds_east(3600));
        let fixed = SessionSettings { time_zone: one_hour_east, ..Default::default() };
        let sessions = std::iter::once(fixed).chain(FIXED_POSIX_ZONES.map(session));
        let columns = [TemporalType::Date, TemporalType::Timestamp];
        for session in sessions {
            for (op, ty) in OPS.into_iter().flat_map(|op| columns.map(|ty| (op, ty))) {
                let instant = utc(2026, 3, 8);
                let (bound_op, bound) = shifted(ty, op, instant, &session);
                let exact = converted(ty, op, instant, &session);
                assert!(exact.matches_comparison(bound_op, bound), "{:?}", session.time_zone);
            }
        }
    }
}
