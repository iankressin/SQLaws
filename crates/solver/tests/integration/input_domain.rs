use crate::support::prelude::*;

type TimestampLiteral = fn(Timestamp) -> ScalarExpression;

const TIMESTAMP_TYPES: [(&str, TimestampLiteral); 2] =
    [("timestamp", timestamp_lit), ("timestamptz", timestamptz_lit)];

fn twentieth_and_twenty_first_centuries() -> InputDomain {
    InputDomain::with_finite_timestamp_range(midnight(1900, 1, 1), midnight(2100, 1, 1))
        .expect("valid range")
}

fn events(at_type: &str, max_bound: usize) -> Verifier {
    verifier(tables(&[("events", &format!("note int, at {at_type} not null"))]), max_bound)
}

fn event_instants(cx: &Counterexample) -> Vec<Timestamp> {
    let instant = |cell: &CellValue| {
        let (CellValue::Timestamp(value) | CellValue::TimestampTz(value)) = cell else {
            panic!("unexpected `at` cell {cell:?}")
        };
        *value
    };
    input_cells(cx, "events", "at").iter().map(instant).collect()
}

fn assert_broken_only_outside(
    ty: &str,
    finite_outside: ScalarExpression,
    is_outside: impl Fn(Timestamp) -> bool,
    side: &str,
) {
    let typed_events = events(ty, 2);
    let plan = notes_where(finite_outside);
    let law = not_null_law("note");
    let narrowed = typed_events.outcome_in(&plan, &law, twentieth_and_twenty_first_centuries());
    assert!(is_proven_up_to(&narrowed, 2), "{ty} {side}: {narrowed:?}");
    let (cx, _) = violated(typed_events.outcome_in(&plan, &law, InputDomain::POSTGRES));
    let witness = event_instants(&cx).into_iter().find(|at| is_outside(*at) && at.is_finite());
    assert!(witness.is_some(), "{ty}: the witness lies {side}: {cx:?}");
}

#[test]
fn a_law_broken_only_outside_the_narrowed_range_is_proven_there_and_violated_by_default() {
    let domain = twentieth_and_twenty_first_centuries();
    let (min, max) = (domain.finite_timestamp_min(), domain.finite_timestamp_max());
    for (ty, literal) in TIMESTAMP_TYPES {
        let infinity = literal(Timestamp::INFINITY);
        let above_max = and(gt(ucol("at"), literal(max)), lt(ucol("at"), infinity));
        assert_broken_only_outside(ty, above_max, |at| max < at, "above the narrowed max");
        let neg_infinity = literal(Timestamp::NEG_INFINITY);
        let below_min = and(lt(ucol("at"), literal(min)), gt(ucol("at"), neg_infinity));
        assert_broken_only_outside(ty, below_min, |at| at < min, "below the narrowed min");
    }
}

#[test]
fn narrowed_timestamps_stay_in_range_or_infinite_while_dates_keep_postgresql_full_range() {
    let domain = twentieth_and_twenty_first_centuries();
    let (min, max) = (domain.finite_timestamp_min(), domain.finite_timestamp_max());
    let law = not_null_law("note");
    for (ty, literal) in TIMESTAMP_TYPES {
        let typed_events = events(ty, 3);
        let after_max = notes_where(gt(ucol("at"), literal(max)));
        let (cx, _) = violated(typed_events.outcome_in(&after_max, &law, domain));
        assert!(event_instants(&cx).contains(&Timestamp::INFINITY), "{ty}: infinity stays allowed");
        let every_row = notes_where(ScalarExpression::Literal(Literal::Bool(true)));
        let (cx, _) = violated(typed_events.outcome_in(&every_row, &law, domain));
        for at in event_instants(&cx) {
            assert!(!at.is_finite() || (min <= at && at <= max), "{ty}: {at} escapes the range");
        }
    }

    let after_2100 = Date::from_civil(CivilDate::new(2100, 1, 2)).expect("valid date");
    let finite_after =
        and(gt(ucol("day"), date_lit(after_2100)), lt(ucol("day"), date_lit(Date::INFINITY)));
    let days = verifier(tables(&[("events", "note int, day date not null")]), 2);
    for input_domain in [InputDomain::POSTGRES, domain] {
        let outcome = days.outcome_in(&notes_where(finite_after.clone()), &law, input_domain);
        assert!(matches!(outcome, Outcome::Violated { .. }), "dates keep their range: {outcome:?}");
    }
}

#[test]
fn postgres_domain_is_the_default_matches_verify_and_invalid_narrowing_is_rejected() {
    assert_eq!(InputDomain::default(), InputDomain::POSTGRES);
    let plan = notes_where(gt(ucol("at"), timestamp_lit(Timestamp::MAX)));
    let timestamp_events = events("timestamp", 2);
    let verification =
        timestamp_events.spec(&not_null_law("note")).bind(&plan).expect("the spec must bind").spec;
    assert_eq!(
        verify_in_domain(&plan, &verification, InputDomain::POSTGRES),
        verify(&plan, &verification)
    );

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
