use std::cmp::Ordering;
use std::collections::BTreeSet;

use sqlws_ir::temporal::MICROS_PER_DAY;
use sqlws_ir::{BinaryOp, Date, ScalarExpression, Timestamp};

use crate::temporal::{SessionSettings, TemporalError, ZoneRules};

use super::operators::ComparisonOp;
use super::temporal::{TemporalType, TemporalValue};

// PostgreSQL converts a local time to an instant at most the zone's largest UTC offset away
// from it, so only local times within that offset of the instant can compare either way; and a
// transition only changes how it reads local times within that offset of the transition or one
// day after it.
const TRANSITION_SEARCH_RADIUS: i64 = 2 * ZoneRules::MAX_NAMED_OFFSET_MICROS + MICROS_PER_DAY;

/// The values of a `date` or `timestamp` column `c` for which `PostgreSQL` finds
/// `c::timestamptz OP instant` true, as maximal intervals of one integer line on which every
/// value of the column's type has an ordinal (see [`Domain`]).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Preimage {
    domain: Domain,
    intervals: Vec<Interval>,
}

/// The values of one temporal type laid out on one integer line: finite values keep their days
/// or microseconds, `-infinity` sits just below the finite range and `infinity` just above it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Domain {
    ty: TemporalType,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Edge {
    Closed(i64),
    Open(i64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Interval {
    lower: Edge,
    upper: Edge,
}

/// Local wall-clock times `start..end` that all convert to an instant with the same UTC offset.
#[derive(Clone, Copy, Debug)]
struct Piece {
    start: i64,
    end: i64,
    offset: i64,
}

impl Preimage {
    /// The exact preimage when the session zone's offset changes, so converting the column is not
    /// a shift and comparing the column with the shifted `instant` can be wrong. `None` for
    /// fixed-offset rules (including a zone name such as `UTC+167` that resolves to one),
    /// infinite instants and instants far from any transition, where the shifted comparison is
    /// exact.
    pub(super) fn of_zone_conversion(
        column: TemporalType,
        op: ComparisonOp,
        instant: Timestamp,
        session: &SessionSettings,
    ) -> Result<Option<Self>, TemporalError> {
        let rules = session.zone_rules()?;
        match rules {
            ZoneRules::Fixed(_) => return Ok(None),
            ZoneRules::Named(_) => {}
        }
        if !instant.is_finite() {
            return Ok(None);
        }
        let domain = Domain { ty: column };
        let intervals = match column {
            TemporalType::Date => Some(date_preimage(op, instant, session)?),
            TemporalType::Timestamp => timestamp_preimage(op, instant.micros(), &rules)?,
            TemporalType::TimestampTz => None,
        };
        Ok(intervals.map(|intervals| Self { domain, intervals: merge(intervals) }))
    }

    /// Whether `column OP bound` selects exactly these values.
    pub(super) fn matches_comparison(&self, op: ComparisonOp, bound: TemporalValue) -> bool {
        let actual = self.intervals.iter().map(|interval| (interval.first(), interval.last()));
        actual.eq(self.domain.comparison_intervals(op, bound))
    }

    /// A predicate over `column` that is TRUE exactly for these values, FALSE for every other
    /// value and NULL for NULL: a disjunction of interval comparisons, or a conjunction of `<>`
    /// when only isolated values are excluded.
    pub(super) fn predicate(&self, column: &ScalarExpression) -> ScalarExpression {
        let atom = |op: ComparisonOp, ordinal: i64| {
            let value = ScalarExpression::Literal(self.domain.value(ordinal).literal());
            op.apply(column.clone(), value)
        };
        let negative_infinity = self.domain.negative_infinity();
        if self.intervals.is_empty() {
            return atom(ComparisonOp::Lt, negative_infinity);
        }
        if let Some(excluded) = self.excluded_points() {
            let inequalities = excluded.into_iter().map(|point| atom(ComparisonOp::Neq, point));
            return combine(BinaryOp::And, inequalities)
                .unwrap_or_else(|| atom(ComparisonOp::Gte, negative_infinity));
        }
        let members =
            self.intervals.iter().map(|interval| self.interval_predicate(*interval, &atom));
        combine(BinaryOp::Or, members).unwrap_or_else(|| atom(ComparisonOp::Lt, negative_infinity))
    }

    fn interval_predicate(
        &self,
        interval: Interval,
        atom: &impl Fn(ComparisonOp, i64) -> ScalarExpression,
    ) -> ScalarExpression {
        let (first, last) = (interval.first(), interval.last());
        if first == last {
            return atom(ComparisonOp::Eq, first);
        }
        let lower = (first > self.domain.negative_infinity()).then(|| match interval.lower {
            Edge::Closed(value) => atom(ComparisonOp::Gte, value),
            Edge::Open(value) => atom(ComparisonOp::Gt, value),
        });
        let upper = (last < self.domain.infinity()).then(|| match interval.upper {
            Edge::Closed(value) => atom(ComparisonOp::Lte, value),
            Edge::Open(value) => atom(ComparisonOp::Lt, value),
        });
        combine(BinaryOp::And, lower.into_iter().chain(upper))
            .unwrap_or_else(|| atom(ComparisonOp::Gte, self.domain.negative_infinity()))
    }

    /// The values outside these intervals when each of them is isolated.
    fn excluded_points(&self) -> Option<Vec<i64>> {
        let mut excluded = Vec::new();
        let mut next_uncovered = self.domain.negative_infinity();
        for interval in &self.intervals {
            match interval.first().saturating_sub(next_uncovered) {
                0 => {}
                1 => excluded.push(next_uncovered),
                _ => return None,
            }
            next_uncovered = interval.last().saturating_add(1);
        }
        match self.domain.infinity().saturating_add(1).saturating_sub(next_uncovered) {
            0 => Some(excluded),
            1 => {
                excluded.push(next_uncovered);
                Some(excluded)
            }
            _ => None,
        }
    }
}

fn combine(
    op: BinaryOp,
    operands: impl IntoIterator<Item = ScalarExpression>,
) -> Option<ScalarExpression> {
    operands.into_iter().reduce(|left, right| ScalarExpression::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    })
}

impl Domain {
    fn finite_bounds(self) -> (i64, i64) {
        match self.ty {
            TemporalType::Date => (i64::from(Date::MIN.days()), i64::from(Date::MAX.days())),
            TemporalType::Timestamp | TemporalType::TimestampTz => {
                (Timestamp::MIN.micros(), Timestamp::MAX.micros())
            }
        }
    }

    fn negative_infinity(self) -> i64 {
        self.finite_bounds().0 - 1
    }

    fn infinity(self) -> i64 {
        self.finite_bounds().1 + 1
    }

    fn ordinal(self, value: TemporalValue) -> i64 {
        let (raw, is_finite) = match value {
            TemporalValue::Date(date) => (i64::from(date.days()), date.is_finite()),
            TemporalValue::Timestamp(timestamp) | TemporalValue::TimestampTz(timestamp) => {
                (timestamp.micros(), timestamp.is_finite())
            }
        };
        match (is_finite, raw < 0) {
            (true, _) => raw,
            (false, true) => self.negative_infinity(),
            (false, false) => self.infinity(),
        }
    }

    fn value(self, ordinal: i64) -> TemporalValue {
        match self.ty {
            TemporalType::Date => TemporalValue::Date(date_at(ordinal)),
            TemporalType::Timestamp => TemporalValue::Timestamp(timestamp_at(ordinal)),
            TemporalType::TimestampTz => TemporalValue::TimestampTz(timestamp_at(ordinal)),
        }
    }

    fn comparison_intervals(self, op: ComparisonOp, bound: TemporalValue) -> Vec<(i64, i64)> {
        let (low, high) = (self.negative_infinity(), self.infinity());
        let bound = self.ordinal(bound);
        let (below, above) = (bound.saturating_sub(1), bound.saturating_add(1));
        let candidates = match op {
            ComparisonOp::Eq => [(bound, bound), (1, 0)],
            ComparisonOp::Neq => [(low, below), (above, high)],
            ComparisonOp::Lt => [(low, below), (1, 0)],
            ComparisonOp::Lte => [(low, bound), (1, 0)],
            ComparisonOp::Gt => [(above, high), (1, 0)],
            ComparisonOp::Gte => [(bound, high), (1, 0)],
        };
        candidates.into_iter().filter(|(first, last)| first <= last).collect()
    }
}

fn date_at(ordinal: i64) -> Date {
    if ordinal < i64::from(Date::MIN.days()) {
        return Date::NEG_INFINITY;
    }
    let finite = i32::try_from(ordinal).ok().and_then(Date::from_days);
    finite.filter(|date| date.is_finite()).unwrap_or(Date::INFINITY)
}

fn timestamp_at(ordinal: i64) -> Timestamp {
    if ordinal < Timestamp::MIN.micros() {
        return Timestamp::NEG_INFINITY;
    }
    let finite = Timestamp::from_micros(ordinal);
    finite.filter(|timestamp| timestamp.is_finite()).unwrap_or(Timestamp::INFINITY)
}

impl Edge {
    const fn first_member(self) -> i64 {
        match self {
            Self::Closed(value) => value,
            Self::Open(value) => value.saturating_add(1),
        }
    }

    const fn last_member(self) -> i64 {
        match self {
            Self::Closed(value) => value,
            Self::Open(value) => value.saturating_sub(1),
        }
    }
}

impl Interval {
    const fn first(self) -> i64 {
        self.lower.first_member()
    }

    const fn last(self) -> i64 {
        self.upper.last_member()
    }

    fn new(lower: Edge, upper: Edge) -> Option<Self> {
        let interval = Self { lower, upper };
        (interval.first() <= interval.last()).then_some(interval)
    }

    fn point(ordinal: i64) -> Self {
        Self { lower: Edge::Closed(ordinal), upper: Edge::Closed(ordinal) }
    }
}

fn merge(mut intervals: Vec<Interval>) -> Vec<Interval> {
    intervals.sort_by_key(|interval| interval.first());
    let mut merged: Vec<Interval> = Vec::with_capacity(intervals.len());
    for next in intervals {
        match merged.last_mut() {
            Some(current) if next.first() <= current.last().saturating_add(1) => {
                if next.last() > current.last() {
                    current.upper = next.upper;
                }
            }
            Some(_) | None => merged.push(next),
        }
    }
    merged
}

// PostgreSQL converts a date to an instant at most the zone's largest UTC offset away from its
// local midnight, so a date whose midnight lies more than that offset below the instant converts
// to something smaller and one more than that offset above it to something larger; only the few
// dates in between need converting one by one.
fn date_preimage(
    op: ComparisonOp,
    instant: Timestamp,
    session: &SessionSettings,
) -> Result<Vec<Interval>, TemporalError> {
    let domain = Domain { ty: TemporalType::Date };
    let (first, last) = date_window(instant.micros());
    let mut intervals = Vec::new();
    if op.holds(Ordering::Less) {
        intervals.extend(Interval::new(
            Edge::Closed(domain.negative_infinity()),
            Edge::Closed(first.saturating_sub(1)),
        ));
    }
    for days in first..=last {
        let date = date_at(days);
        if op.holds(TemporalValue::Date(date).cmp_as_instant(instant, session)?) {
            intervals.push(Interval::point(days));
        }
    }
    if op.holds(Ordering::Greater) {
        intervals.extend(Interval::new(
            Edge::Closed(last.saturating_add(1)),
            Edge::Closed(domain.infinity()),
        ));
    }
    Ok(intervals)
}

fn date_window(instant: i64) -> (i64, i64) {
    let (min, max) = Domain { ty: TemporalType::Date }.finite_bounds();
    let day_of = |micros: i64| micros.div_euclid(MICROS_PER_DAY).clamp(min, max);
    let radius = ZoneRules::MAX_NAMED_OFFSET_MICROS;
    (day_of(instant.saturating_sub(radius)), day_of(instant.saturating_add(radius)))
}

fn timestamp_preimage(
    op: ComparisonOp,
    instant: i64,
    rules: &ZoneRules,
) -> Result<Option<Vec<Interval>>, TemporalError> {
    let breakpoints = local_breakpoints(rules, instant)?;
    if breakpoints.is_empty() {
        return Ok(None);
    }
    let domain = Domain { ty: TemporalType::Timestamp };
    let mut intervals = Vec::new();
    for piece in pieces(rules, &breakpoints, instant) {
        intervals.extend(piece.solutions(op, instant).into_iter().flatten());
    }
    if op.holds(Ordering::Less) {
        intervals.push(Interval::point(domain.negative_infinity()));
    }
    if op.holds(Ordering::Greater) {
        intervals.push(Interval::point(domain.infinity()));
    }
    Ok(Some(intervals))
}

// A forward transition skips the local times from `instant + offset before` up to
// `instant + offset after`, a backward one repeats them; PostgreSQL's DetermineTimeZoneOffset
// switches to the offset after the transition somewhere in that span, and since it only looks
// at the first transition later than the local time minus one day, also one day after the
// transition.
fn local_breakpoints(rules: &ZoneRules, instant: i64) -> Result<BTreeSet<i64>, TemporalError> {
    let clamp =
        |micros: i64| timestamp_at(micros.clamp(Timestamp::MIN.micros(), Timestamp::MAX.micros()));
    let start = clamp(instant.saturating_sub(TRANSITION_SEARCH_RADIUS));
    let end = clamp(instant.saturating_add(TRANSITION_SEARCH_RADIUS));
    let mut breakpoints = BTreeSet::new();
    for transition in rules.transitions_between(start, end) {
        breakpoints.insert(rules.instant_to_local(transition)?.micros());
        if let Some(previous) = transition.checked_add_micros(-1) {
            breakpoints.insert(rules.instant_to_local(previous)?.micros().saturating_add(1));
        }
        breakpoints.insert(transition.micros().saturating_add(MICROS_PER_DAY));
    }
    breakpoints
        .retain(|local| *local > Timestamp::MIN.micros() && *local <= Timestamp::MAX.micros());
    Ok(breakpoints)
}

/// The pieces between breakpoints, each with the offset its local times nearest `instant` are
/// read with: only those can compare differently under another offset.
fn pieces(rules: &ZoneRules, breakpoints: &BTreeSet<i64>, instant: i64) -> Vec<Piece> {
    let starts = std::iter::once(Timestamp::MIN.micros()).chain(breakpoints.iter().copied());
    let ends = breakpoints.iter().copied().chain(std::iter::once(Timestamp::MAX.micros() + 1));
    let piece = |(start, end): (i64, i64)| {
        let probe = instant.max(start).min(end - 1);
        Piece { start, end, offset: rules.offset_of_local(probe).micros_east() }
    };
    starts.zip(ends).map(piece).collect()
}

impl Piece {
    /// The local times of this piece whose conversion compares with `instant` as `op`: the
    /// conversion subtracts one offset throughout the piece, so it is increasing there and the
    /// local time that converts to `instant` splits the piece.
    fn solutions(self, op: ComparisonOp, instant: i64) -> [Option<Interval>; 2] {
        let local = instant.saturating_add(self.offset);
        match op {
            ComparisonOp::Lt => [self.below(Edge::Open(local)), None],
            ComparisonOp::Lte => [self.below(Edge::Closed(local)), None],
            ComparisonOp::Gt => [self.above(Edge::Open(local)), None],
            ComparisonOp::Gte => [self.above(Edge::Closed(local)), None],
            ComparisonOp::Eq => [self.contains(local).then(|| Interval::point(local)), None],
            ComparisonOp::Neq => [self.below(Edge::Open(local)), self.above(Edge::Open(local))],
        }
    }

    const fn contains(self, local: i64) -> bool {
        self.start <= local && local < self.end
    }

    fn below(self, upper: Edge) -> Option<Interval> {
        let piece_end = Edge::Open(self.end);
        let upper = if upper.last_member() < piece_end.last_member() { upper } else { piece_end };
        Interval::new(Edge::Closed(self.start), upper)
    }

    fn above(self, lower: Edge) -> Option<Interval> {
        let piece_start = Edge::Closed(self.start);
        let lower =
            if lower.first_member() > piece_start.first_member() { lower } else { piece_start };
        Interval::new(lower, Edge::Open(self.end))
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;
    use std::collections::BTreeSet;

    use sqlws_ir::temporal::{MICROS_PER_DAY, MICROS_PER_SECOND};
    use sqlws_ir::{
        BinaryOp, CivilDate, CivilTime, ColumnName, ColumnRef, Date, ScalarExpression, Timestamp,
    };

    use super::Preimage;
    use crate::lower::compare::comparison_bound;
    use crate::lower::operators::ComparisonOp;
    use crate::lower::temporal::{TemporalType, TemporalValue};
    use crate::temporal::{DateOrder, SessionSettings, SessionTimeZone, ZoneRules};

    const OPS: [ComparisonOp; 6] = [
        ComparisonOp::Eq,
        ComparisonOp::Neq,
        ComparisonOp::Lt,
        ComparisonOp::Lte,
        ComparisonOp::Gt,
        ComparisonOp::Gte,
    ];
    const MICROS_PER_MINUTE: i64 = 60 * MICROS_PER_SECOND;
    const MICROS_PER_HOUR: i64 = 60 * MICROS_PER_MINUTE;
    const LARGE_OFFSET_DAYLIGHT_ZONES: [&str; 3] =
        ["AAA24:59BBB-24:59", "AAA-24:59BBB24:59", "AAA-23:59BBB"];
    const FIXED_POSIX_ZONES: [&str; 4] = ["UTC+167", "UTC-167", "UTC+167:59:60", "UTC+05"];

    fn session(zone: &str) -> SessionSettings {
        SessionSettings {
            time_zone: SessionTimeZone::Named(zone.into()),
            date_order: DateOrder::Mdy,
            ..SessionSettings::default()
        }
    }

    fn utc(year: i32, month: u8, day: u8) -> Timestamp {
        let midnight = CivilTime { hour: 0, minute: 0, second: 0, microsecond: 0 };
        Timestamp::from_civil(CivilDate::new(year, month, day), midnight).expect("valid date")
    }

    fn column() -> ScalarExpression {
        ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new("c")))
    }

    fn lowered(
        ty: TemporalType,
        op: ComparisonOp,
        instant: Timestamp,
        session: &SessionSettings,
    ) -> ScalarExpression {
        let placement = TemporalValue::TimestampTz(instant).place_in(ty, session).expect("placed");
        let (bound_op, bound) = comparison_bound(op, placement);
        let preimage = Preimage::of_zone_conversion(ty, op, instant, session).expect("converted");
        match preimage {
            Some(exact) if !exact.matches_comparison(bound_op, bound) => exact.predicate(&column()),
            Some(_) | None => bound_op.apply(column(), ScalarExpression::Literal(bound.literal())),
        }
    }

    fn holds(predicate: &ScalarExpression, value: TemporalValue) -> bool {
        let ScalarExpression::Binary { op, left, right } = predicate else {
            panic!("unexpected predicate {predicate}");
        };
        match op {
            BinaryOp::And => holds(left, value) && holds(right, value),
            BinaryOp::Or => holds(left, value) || holds(right, value),
            BinaryOp::Eq
            | BinaryOp::Neq
            | BinaryOp::Lt
            | BinaryOp::Lte
            | BinaryOp::Gt
            | BinaryOp::Gte
            | BinaryOp::TextBefore
            | BinaryOp::Like
            | BinaryOp::ILike
            | BinaryOp::Add
            | BinaryOp::Sub => {
                let ScalarExpression::Literal(literal) = right.as_ref() else {
                    panic!("unexpected comparison {predicate}");
                };
                let bound = TemporalValue::from_literal(literal).expect("temporal literal");
                let op = OPS.into_iter().find(|cmp| cmp.binary_op() == *op).expect("comparison");
                op.holds(value.cmp(&bound))
            }
        }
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
        let near = transitions(
            rules,
            Timestamp::from_micros(x - 4 * MICROS_PER_DAY).expect("finite"),
            Timestamp::from_micros(x + 4 * MICROS_PER_DAY).expect("finite"),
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
        locals
            .into_iter()
            .map(|local| TemporalValue::Timestamp(Timestamp::from_micros(local).expect("valid")))
            .collect()
    }

    fn probed_dates(instant: Timestamp) -> Vec<TemporalValue> {
        let day = instant.date().expect("date").days();
        let mut dates: Vec<Date> =
            (day - 9..=day + 9).map(|days| Date::from_days(days).expect("date")).collect();
        dates.extend([Date::NEG_INFINITY, Date::MIN, Date::MAX, Date::INFINITY]);
        dates.into_iter().map(TemporalValue::Date).collect()
    }

    fn assert_lowering_matches(
        session: &SessionSettings,
        ty: TemporalType,
        instant: Timestamp,
        values: &[TemporalValue],
        ordering: impl Fn(TemporalValue) -> Ordering,
    ) {
        for op in OPS {
            let predicate = lowered(ty, op, instant, session);
            for value in values {
                assert_eq!(
                    holds(&predicate, *value),
                    op.holds(ordering(*value)),
                    "{:?}: c {op:?} {} lowered to {predicate}, at c = {value:?}",
                    session.time_zone,
                    instant.display_utc()
                );
            }
        }
    }

    fn assert_timestamp_preimages(zone: &str, from: Timestamp, to: Timestamp) {
        let session = session(zone);
        let rules = session.zone_rules().expect("bundled zone");
        let instants = probed_instants(&rules, from, to);
        assert!(!instants.is_empty(), "{zone} has no transitions in range");
        for instant in instants {
            let ordering = |value: TemporalValue| match rules.local_to_instant(timestamp_of(value))
            {
                Ok(converted) => converted.cmp(&instant),
                Err(_) => value.cmp_as_instant(instant, &session).expect("comparable"),
            };
            let locals = probed_locals(&rules, instant);
            assert_lowering_matches(&session, TemporalType::Timestamp, instant, &locals, ordering);
        }
    }

    fn timestamp_of(value: TemporalValue) -> Timestamp {
        match value {
            TemporalValue::Timestamp(timestamp) | TemporalValue::TimestampTz(timestamp) => {
                timestamp
            }
            TemporalValue::Date(_) => panic!("not a timestamp"),
        }
    }

    fn assert_date_preimages(zone: &str, from: Timestamp, to: Timestamp) {
        let session = session(zone);
        let rules = session.zone_rules().expect("bundled zone");
        for instant in probed_instants(&rules, from, to) {
            let ordering =
                |value: TemporalValue| value.cmp_as_instant(instant, &session).expect("comparable");
            let dates = probed_dates(instant);
            assert_lowering_matches(&session, TemporalType::Date, instant, &dates, ordering);
        }
    }

    #[test]
    fn timestamp_preimages_match_the_conversion_around_transitions() {
        assert_timestamp_preimages("America/New_York", utc(2026, 1, 1), utc(2027, 1, 1));
        assert_timestamp_preimages("America/Sao_Paulo", utc(2018, 10, 1), utc(2019, 3, 1));
        assert_timestamp_preimages("Pacific/Apia", utc(2011, 9, 1), utc(2012, 1, 1));
        assert_timestamp_preimages("Australia/Lord_Howe", utc(2026, 1, 1), utc(2027, 1, 1));
        assert_timestamp_preimages("Europe/Dublin", utc(2026, 1, 1), utc(2027, 1, 1));
        assert_timestamp_preimages("Europe/Moscow", utc(2011, 3, 1), utc(2011, 4, 1));
        assert_timestamp_preimages("Europe/Moscow", utc(2014, 10, 1), utc(2014, 11, 1));
        assert_timestamp_preimages("Asia/Kathmandu", utc(1985, 1, 1), utc(1987, 1, 1));
        for zone in LARGE_OFFSET_DAYLIGHT_ZONES {
            assert_timestamp_preimages(zone, utc(2026, 1, 1), utc(2027, 1, 1));
        }
    }

    #[test]
    fn date_preimages_match_the_conversion_around_transitions() {
        assert_date_preimages("America/Sao_Paulo", utc(2018, 10, 1), utc(2019, 3, 1));
        assert_date_preimages("America/Santiago", utc(2026, 1, 1), utc(2027, 1, 1));
        assert_date_preimages("Pacific/Apia", utc(2011, 9, 1), utc(2012, 1, 1));
        assert_date_preimages("America/New_York", utc(2026, 1, 1), utc(2027, 1, 1));
        assert_date_preimages("America/Havana", utc(2026, 1, 1), utc(2027, 1, 1));
        for zone in LARGE_OFFSET_DAYLIGHT_ZONES {
            assert_date_preimages(zone, utc(2026, 1, 1), utc(2027, 1, 1));
        }
    }

    #[test]
    fn zone_names_with_one_offset_compare_through_the_shift() {
        let midnight = utc(2026, 1, 1);
        let after = |micros: i64| midnight.checked_add_micros(micros).expect("finite");
        let week_later = 6 * MICROS_PER_DAY + 23 * MICROS_PER_HOUR;
        let instants = [
            midnight,
            after(week_later),
            after(week_later + 1),
            after(week_later - MICROS_PER_HOUR),
        ];
        for zone in FIXED_POSIX_ZONES {
            for instant in instants {
                assert_conversions_match(&session(zone), instant);
            }
        }
    }

    fn assert_conversions_match(session: &SessionSettings, instant: Timestamp) {
        let rules = session.zone_rules().expect("known zone");
        let ordering =
            |value: TemporalValue| value.cmp_as_instant(instant, session).expect("comparable");
        let dates = probed_dates(instant);
        assert_lowering_matches(session, TemporalType::Date, instant, &dates, ordering);
        let locals = probed_locals(&rules, instant);
        assert_lowering_matches(session, TemporalType::Timestamp, instant, &locals, ordering);
    }

    #[test]
    fn fixed_offset_sessions_keep_the_shifted_comparison() {
        let fixed = SessionSettings {
            time_zone: SessionTimeZone::Fixed(crate::temporal::UtcOffset::from_seconds_east(3600)),
            date_order: DateOrder::Mdy,
            ..SessionSettings::default()
        };
        let sessions = std::iter::once(fixed).chain(FIXED_POSIX_ZONES.map(session));
        let columns = [TemporalType::Date, TemporalType::Timestamp];
        for session in sessions {
            for (op, ty) in OPS.into_iter().flat_map(|op| columns.map(|ty| (op, ty))) {
                let preimage = Preimage::of_zone_conversion(ty, op, utc(2026, 3, 8), &session);
                assert_eq!(preimage, Ok(None), "{:?}", session.time_zone);
            }
        }
    }
}
