use std::num::NonZeroU64;

use super::ScalarCx;
use crate::test_support::*;
use crate::z3_ops::z3_or;

const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;

fn at(text: &str) -> Timestamp {
    let (date, time) = text.split_once(' ').unwrap();
    let mut parts = date.rsplitn(3, '-').map(|part| part.parse::<i32>().unwrap());
    let (day, month, year) = (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap());
    let small = |part: i32| u8::try_from(part).unwrap();
    let date = CivilDate { year, month: small(month), day: small(day) };
    let mut clock = time.split([':', '.']).map(|part| part.parse::<i32>().unwrap());
    let mut next = || clock.next().unwrap_or(0);
    let (hour, minute, second) = (small(next()), small(next()), small(next()));
    let microsecond = u32::try_from(next()).unwrap();
    Timestamp::from_civil(date, CivilTime { hour, minute, second, microsecond }).unwrap()
}

fn bin(stride: i64, origin: Timestamp) -> TimeStep {
    TimeStep::Bin { stride: NonZeroU64::new(stride.unsigned_abs()).unwrap(), origin }
}

fn steps() -> Vec<TimeStep> {
    use CalendarUnit::*;
    let units = [Month, Quarter, Year, Decade, Century, Millennium].map(TimeStep::Trunc);
    let months = [1, -1, 11, -12, 25, 40_000].map(TimeStep::AddMonths);
    let shifts = [HOUR, -HOUR, 0, 1, 30 * DAY].map(TimeStep::AddMicros);
    let bins = [
        bin(DAY, at("2000-01-01 00:00")),
        bin(7 * DAY, at("2000-01-03 00:00")),
        bin(HOUR, at("2001-02-03 00:07")),
        bin(1, at("2000-01-01 00:00")),
    ];
    units.into_iter().chain(months).chain(shifts).chain(bins).collect()
}

fn ops() -> Vec<TimeOp> {
    use TimeField::*;
    let fields = [
        Epoch,
        Year,
        Quarter,
        Month,
        Day,
        DayOfWeek,
        IsoDayOfWeek,
        DayOfYear,
        Hour,
        Minute,
        Second,
        Milliseconds,
        Microseconds,
    ];
    let later = [
        (at("1970-01-01 00:00"), TimeStep::AddMicros(2 * HOUR)),
        (at("2026-11-01 06:00"), TimeStep::AddMicros(-5 * HOUR)),
    ];
    let zone = TimeMap { first: TimeStep::AddMicros(HOUR), later: later.into() };
    let maps = steps().into_iter().map(TimeMap::from).chain([zone]);
    [TimeOp::ToDate, TimeOp::ToTimestamp, TimeOp::ToTimestampTz]
        .into_iter()
        .chain(maps.map(TimeOp::Map))
        .chain(fields.map(TimeOp::Extract))
        .collect()
}

fn instants() -> Vec<Timestamp> {
    let texts = [
        "2000-01-01 00:00",
        "1999-12-31 23:59:59.999999",
        "2000-02-29 12:34:56.789",
        "1900-02-28 23:00",
        "2100-03-01 00:00",
        "2024-02-29 00:00",
        "2026-01-31 10:00",
        "2026-11-01 05:59:59.999999",
        "2026-11-01 06:00",
        "1970-01-01 00:00",
        "2001-01-01 00:00",
        "0-02-29 00:00",
        "-1-12-31 01:00",
        "1-01-01 00:00",
        "2400-12-31 23:59:59",
    ];
    let ends = [Timestamp::MIN, Timestamp::MAX, Timestamp::NEG_INFINITY, Timestamp::INFINITY];
    texts.map(at).into_iter().chain(ends).collect()
}

fn cells() -> Vec<CellValue> {
    let dates = [Date::MIN, Date::MAX, Date::NEG_INFINITY, Date::INFINITY];
    let nearby = instants().into_iter().filter_map(Timestamp::date);
    let instants = instants().into_iter();
    let stamps = instants.flat_map(|at| [CellValue::Timestamp(at), CellValue::TimestampTz(at)]);
    stamps.chain(nearby.chain(dates).map(CellValue::Date)).collect()
}

fn symbolic(cell: &CellValue) -> SymVal {
    match cell {
        CellValue::Date(date) => date_val(Some(*date)),
        CellValue::Timestamp(at) => timestamp_val(Some(*at)),
        CellValue::TimestampTz(at) => timestamptz_val(Some(*at)),
        CellValue::Numeric(number) => numeric_val(Some(&number.to_string())),
        CellValue::Null
        | CellValue::Int(_)
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Opaque(_) => panic!("{cell:?} is not a result"),
    }
}

/// Proves every in-range result of `op` equal to the concrete one, in one query.
fn assert_agrees(op: &TimeOp, cells: &[CellValue]) {
    let domain = TextDomain::from_plans([]);
    let cx = ScalarCx::new(&domain);
    let mut differences = Vec::new();
    for cell in cells {
        let Some(expected) = op.apply(cell) else { continue };
        let actual = cx.times.eval(op, Some(&symbolic(cell))).unwrap();
        cx.times.require_in_range(&Bool::from_bool(true));
        let same = if expected == CellValue::Null {
            actual.is_null().clone()
        } else {
            actual.is_not_distinct_from(&symbolic(&expected)).unwrap()
        };
        differences.push(same.not());
    }
    let facts = cx.times.take_facts();
    assert_eq!(check(&facts, []), SatResult::Sat, "{op:?}");
    assert_eq!(check(&facts, [z3_or(&differences)]), SatResult::Unsat, "{op:?}");
}

fn assert_out_of_range(op: &TimeOp, cell: &CellValue) {
    let domain = TextDomain::from_plans([]);
    let cx = ScalarCx::new(&domain);
    cx.times.eval(op, Some(&symbolic(cell))).unwrap();
    cx.times.require_in_range(&Bool::from_bool(true));
    assert_eq!(check(&cx.times.take_facts(), []), SatResult::Unsat, "{op:?} {cell:?}");
}

fn accepts(op: &TimeOp, cell: &CellValue) -> bool {
    !(matches!(cell, CellValue::Date(_)) && matches!(op, TimeOp::Map(_)))
}

fn assert_ops_agree(selected: impl Fn(&TimeOp) -> bool, cells: &[CellValue]) {
    for op in ops().iter().filter(|op| selected(op)) {
        for cell in cells.iter().filter(|cell| accepts(op, cell)) {
            assert_agrees(op, std::slice::from_ref(cell));
        }
    }
}

fn step(op: &TimeOp) -> Option<TimeStep> {
    if let TimeOp::Map(map) = op { Some(map.first) } else { None }
}

fn assert_steps_agree(selected: impl Fn(TimeStep) -> bool) {
    let stamps: Vec<CellValue> = instants().into_iter().map(CellValue::Timestamp).collect();
    assert_ops_agree(|op| step(op).is_some_and(&selected), &stamps);
}

fn is_calendar(op: &TimeOp) -> bool {
    matches!(step(op), Some(TimeStep::Trunc(_) | TimeStep::AddMonths(_)))
}

#[test]
fn symbolic_months_quarters_and_years_equal_the_concrete_ones() {
    use CalendarUnit::{Month, Quarter, Year};
    assert_steps_agree(|step| matches!(step, TimeStep::Trunc(Month | Quarter | Year)));
}

#[test]
fn symbolic_decades_equal_the_concrete_ones() {
    assert_steps_agree(|step| step == TimeStep::Trunc(CalendarUnit::Decade));
}

#[test]
fn symbolic_centuries_and_millennia_equal_the_concrete_ones() {
    use CalendarUnit::{Century, Millennium};
    assert_steps_agree(|step| matches!(step, TimeStep::Trunc(Century | Millennium)));
}

#[test]
fn symbolic_month_shifts_within_a_year_equal_the_concrete_ones() {
    assert_steps_agree(|step| matches!(step, TimeStep::AddMonths(-1..=11)));
}

#[test]
fn symbolic_month_shifts_of_years_equal_the_concrete_ones() {
    assert_steps_agree(|step| matches!(step, TimeStep::AddMonths(..-1 | 12..)));
}

#[test]
fn symbolic_casts_and_fields_equal_the_concrete_ones() {
    assert_ops_agree(|op| step(op).is_none(), &cells());
}

#[test]
fn symbolic_shifts_and_bins_equal_the_concrete_ones() {
    assert_ops_agree(|op| step(op).is_some() && !is_calendar(op), &cells());
}

#[test]
fn a_present_row_excludes_results_out_of_range() {
    let (cells, ops) = (cells(), ops());
    let pairs = ops.iter().flat_map(|op| cells.iter().map(move |cell| (op, cell)));
    let rejected: Vec<_> =
        pairs.filter(|(op, cell)| accepts(op, cell) && op.apply(cell).is_none()).collect();
    assert!(rejected.len() >= 20, "{rejected:?}");
    for (op, cell) in rejected {
        assert_out_of_range(op, cell);
    }
}

#[test]
fn a_null_operand_gives_a_null_and_no_range_condition() {
    let domain = TextDomain::from_plans([]);
    for op in ops() {
        for operand in [None, Some(timestamp_val(None))] {
            let cx = ScalarCx::new(&domain);
            let actual = cx.times.eval(&op, operand.as_ref()).unwrap();
            assert!(eval_z3_bool(actual.is_null()), "{op:?}");
            cx.times.require_in_range(&Bool::from_bool(true));
            assert_eq!(check(&cx.times.take_facts(), []), SatResult::Sat, "{op:?}");
        }
    }
}

/// Proves two predicates over finite `x` and `y` equal for every pair of values.
fn assert_equivalent(left: &Expr, right: &Expr) {
    let domain = TextDomain::from_plans([]);
    let cx = ScalarCx::new(&domain);
    let names = ["x", "y"];
    let schema = names.map(|name| col_meta(None, name, SqlType::Timestamp)).to_vec();
    let schema = OutputSchema::with_scopes(schema, BTreeSet::new());
    let values = names.map(|name| SymVal::Timestamp(SymInt::non_null(Int::new_const(name))));
    let finite = names.map(|name| {
        let value = Int::new_const(name);
        super::between(Timestamp::MIN.micros(), &value, Timestamp::MAX.micros())
    });
    let truth = |expr| crate::scalar::eval_predicate(expr, &schema, &values, &cx).unwrap();
    let differ = truth(left).eq(truth(right)).not();
    cx.times.require_in_range(&Bool::from_bool(true));
    let facts: Vec<Bool> = cx.times.take_facts().into_iter().chain(finite).collect();
    assert_eq!(check(&facts, []), SatResult::Sat, "{left} is satisfiable");
    assert_eq!(check(&facts, [differ]), SatResult::Unsat, "{left} equals {right}");
}

#[test]
fn issue_predicates_equal_their_plain_forms_for_every_finite_value() {
    let time = |op, name: &str| unary(UnaryOp::Time(op), ucol(name));
    let map = |step: TimeStep, name| time(TimeOp::Map(step.into()), name);
    let field = |field, name| time(TimeOp::Extract(field), name);
    let stamp = |text| Expr::Literal(Literal::Timestamp(at(text)));
    let during = |from, until| and(gte(ucol("x"), stamp(from)), lt(ucol("x"), stamp(until)));
    let hours = bin(HOUR, at("2000-01-01 00:00"));
    let number = |value: i64| Expr::Literal(Literal::Numeric(Numeric::from_i64(value)));
    let on_the_hour = and(
        eq(field(TimeField::Minute, "x"), number(0)),
        eq(field(TimeField::Second, "x"), number(0)),
    );
    let elapsed = sub(field(TimeField::Epoch, "x"), field(TimeField::Epoch, "y"));
    let day = Date::from_civil(CivilDate::new(2026, 11, 8)).unwrap();
    let on_day = eq(time(TimeOp::ToDate, "x"), Expr::Literal(Literal::Date(day)));
    let month = map(TimeStep::Trunc(CalendarUnit::Month), "x");
    let cases = [
        (eq(map(hours, "x"), ucol("x")), on_the_hour),
        (lt(elapsed, number(86_400)), lt(ucol("x"), map(TimeStep::AddMicros(DAY), "y"))),
        (on_day, during("2026-11-08 00:00", "2026-11-09 00:00")),
        (eq(month, stamp("2026-11-01 00:00")), during("2026-11-01 00:00", "2026-12-01 00:00")),
        (
            lt(map(TimeStep::AddMonths(1), "x"), stamp("2026-12-01 00:00")),
            lt(ucol("x"), stamp("2026-11-01 00:00")),
        ),
    ];
    for (computed, plain) in &cases {
        assert_equivalent(computed, plain);
    }
}
