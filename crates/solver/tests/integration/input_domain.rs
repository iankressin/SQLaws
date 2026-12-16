use sqlws_ir::{
    Catalog, CellValue, CivilDate, ColumnName, Counterexample, Date, Literal, Outcome,
    RelationalExpression, ScalarExpression, SqlType, Timestamp,
};
use sqlws_laws::Call;
use sqlws_solver::{InputDomain, InputDomainError, verify, verify_in_domain};

use crate::support::assert::{Verifier, verifier};
use crate::support::dsl::{
    and, bound, date_lit, gt, input_table, lt, midnight, not_null_col, not_null_law, notes_where,
    null_col, table_catalog, tables, timestamp_lit, timestamptz_lit, ucol,
};

const TIMESTAMP_TYPES: [SqlType; 2] = [SqlType::Timestamp, SqlType::TimestampTz];

fn twentieth_and_twenty_first_centuries() -> InputDomain {
    InputDomain::with_finite_timestamp_range(midnight(1900, 1, 1), midnight(2100, 1, 1))
        .expect("valid range")
}

fn lit_of(ty: SqlType, value: Timestamp) -> ScalarExpression {
    if ty == SqlType::TimestampTz { timestamptz_lit(value) } else { timestamp_lit(value) }
}

fn events_catalog(at_type: SqlType) -> Catalog {
    table_catalog("events", vec![null_col("note", SqlType::Int), not_null_col("at", at_type)])
}

fn violated(outcome: Outcome) -> Counterexample {
    match outcome {
        Outcome::Violated { counterexample, witness: _ } => counterexample,
        Outcome::Proven { bound, uses: _ } => {
            panic!("expected a violation, got a proof up to {bound:?}")
        }
    }
}

fn is_proven_up_to(outcome: &Outcome, expected: usize) -> bool {
    matches!(outcome, Outcome::Proven { bound: proven, .. } if *proven == bound(expected))
}

fn event_instants(cx: &Counterexample) -> Vec<Timestamp> {
    let events = input_table(cx, "events");
    let at = events.column_index(&ColumnName::new("at")).expect("`at` column");
    let instant = |cell: &CellValue| {
        let (CellValue::Timestamp(value) | CellValue::TimestampTz(value)) = cell else {
            panic!("unexpected `at` cell {cell:?}")
        };
        *value
    };
    events.rows.iter().map(|row| instant(&row.cells[at])).collect()
}

fn outcomes(
    plan: &RelationalExpression,
    events: &Verifier,
    law: &Call,
    domain: InputDomain,
) -> (Outcome, Outcome) {
    let full = events.outcome_in(plan, law, InputDomain::POSTGRES);
    (full, events.outcome_in(plan, law, domain))
}

fn assert_broken_only_outside(
    ty: SqlType,
    finite_outside: ScalarExpression,
    is_outside: impl Fn(Timestamp) -> bool,
    side: &str,
) {
    let domain = twentieth_and_twenty_first_centuries();
    let events = verifier(events_catalog(ty), 2);
    let (full, narrowed) =
        outcomes(&notes_where(finite_outside), &events, &not_null_law("note"), domain);
    assert!(is_proven_up_to(&narrowed, 2), "{ty} {side}: {narrowed:?}");
    let cx = violated(full);
    let witness = event_instants(&cx).into_iter().find(|at| is_outside(*at) && at.is_finite());
    assert!(witness.is_some(), "{ty}: the witness lies {side}: {cx:?}");
}

#[test]
fn a_law_broken_only_outside_the_narrowed_range_is_proven_there_and_violated_by_default() {
    let domain = twentieth_and_twenty_first_centuries();
    let (min, max) = (domain.finite_timestamp_min(), domain.finite_timestamp_max());
    for ty in TIMESTAMP_TYPES {
        let infinity = lit_of(ty, Timestamp::INFINITY);
        let above_max = and(gt(ucol("at"), lit_of(ty, max)), lt(ucol("at"), infinity));
        assert_broken_only_outside(ty, above_max, |at| max < at, "above the narrowed max");
        let neg_infinity = lit_of(ty, Timestamp::NEG_INFINITY);
        let below_min = and(lt(ucol("at"), lit_of(ty, min)), gt(ucol("at"), neg_infinity));
        assert_broken_only_outside(ty, below_min, |at| at < min, "below the narrowed min");
    }
}

#[test]
fn narrowed_counterexamples_stay_inside_the_range_or_at_an_infinity() {
    let domain = twentieth_and_twenty_first_centuries();
    let (min, max) = (domain.finite_timestamp_min(), domain.finite_timestamp_max());
    let law = not_null_law("note");
    for ty in TIMESTAMP_TYPES {
        let events = verifier(events_catalog(ty), 3);
        let after_max = notes_where(gt(ucol("at"), lit_of(ty, max)));
        let (_, narrowed) = outcomes(&after_max, &events, &law, domain);
        let instants = event_instants(&violated(narrowed));
        assert!(instants.contains(&Timestamp::INFINITY), "{ty}: infinity stays allowed");

        let every_row = notes_where(ScalarExpression::Literal(Literal::Bool(true)));
        let (_, narrowed) = outcomes(&every_row, &events, &law, domain);
        for at in event_instants(&violated(narrowed)) {
            assert!(!at.is_finite() || (min <= at && at <= max), "{ty}: {at} escapes the range");
        }
    }
}

#[test]
fn narrowing_timestamps_leaves_dates_on_postgresql_full_range() {
    let domain = twentieth_and_twenty_first_centuries();
    let after_2100 = Date::from_civil(CivilDate::new(2100, 1, 2)).expect("valid date");
    let finite_after =
        and(gt(ucol("day"), date_lit(after_2100)), lt(ucol("day"), date_lit(Date::INFINITY)));
    let events = verifier(tables(&[("events", "note int, day date not null")]), 2);
    let (full, narrowed) =
        outcomes(&notes_where(finite_after), &events, &not_null_law("note"), domain);
    assert!(matches!(full, Outcome::Violated { .. }));
    assert!(matches!(narrowed, Outcome::Violated { .. }));
}

#[test]
fn postgres_domain_is_the_default_and_matches_verify() {
    assert_eq!(InputDomain::default(), InputDomain::POSTGRES);
    let plan = notes_where(gt(ucol("at"), timestamp_lit(Timestamp::MAX)));
    let events = verifier(events_catalog(SqlType::Timestamp), 2);
    let verification =
        events.spec(&not_null_law("note")).bind(&plan).expect("the spec must bind").spec;
    assert_eq!(
        verify_in_domain(&plan, &verification, InputDomain::POSTGRES),
        verify(&plan, &verification)
    );
}

#[test]
fn invalid_narrowing_is_rejected() {
    let (early, late) = (midnight(1900, 1, 1), midnight(2100, 1, 1));
    assert_eq!(
        InputDomain::with_finite_timestamp_range(late, early),
        Err(InputDomainError::EmptyTimestampRange { min: late, max: early })
    );
    for (min, max, bound) in [
        (Timestamp::NEG_INFINITY, late, Timestamp::NEG_INFINITY),
        (early, Timestamp::INFINITY, Timestamp::INFINITY),
    ] {
        assert_eq!(
            InputDomain::with_finite_timestamp_range(min, max),
            Err(InputDomainError::InfiniteTimestampBound { bound })
        );
    }
}
