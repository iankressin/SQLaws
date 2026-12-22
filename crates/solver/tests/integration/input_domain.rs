use std::num::NonZeroUsize;

use crate::support::prelude::*;

#[test]
fn integer_bounds_cover_input_columns_and_parameters_at_both_endpoints() {
    let full = InputDomain::default();
    let narrowed = full.with_integer_range(i64::MIN, i64::MAX).unwrap();
    assert_eq!(full.integer_range(), None);
    assert_eq!(
        narrowed.with_bounded_numeric(38, 0).unwrap().integer_range(),
        Some((i64::MIN, i64::MAX))
    );
    assert_eq!(
        full.with_integer_range(1, 0),
        Err(InputDomainError::EmptyIntegerRange { min: 1, max: 0 })
    );
    let events = verifier(tables(&[("events", "id int not null, note int")]), 1);
    let law = not_null_law("note");
    let input = Parameter { position: NonZeroUsize::MIN, ty: SqlType::Int, nullable: false };
    for (value, parameters) in
        [(ucol("id"), vec![]), (ScalarExpression::Parameter(input), vec![input])]
    {
        for (predicate, admitted) in [
            (gt(value.clone(), int_lit(i64::MAX)), false),
            (lt(value.clone(), int_lit(i64::MIN)), false),
            (eq(value.clone(), int_lit(i64::MAX)), true),
            (eq(value.clone(), int_lit(i64::MIN)), true),
        ] {
            let plan = notes_where(predicate);
            let (spec, _) = events.spec(&law).bind_one(&plan);
            let violated_in = |domain| {
                let results = verify_with_parameters(&plan, &spec, domain, &parameters).unwrap();
                let [result]: [ClaimResult; 1] = results.try_into().unwrap();
                violation_up_to(result.outcome, 1).is_some()
            };
            assert_eq!(violated_in(narrowed), admitted, "{plan}");
            assert!(violated_in(full), "{plan}");
        }
    }
}

#[test]
fn bounded_decimals_keep_the_full_declared_precision_and_scale_without_nan() {
    let domain = InputDomain::default().with_bounded_numeric(38, 0).unwrap();
    let prices = verifier(tables(&[("prices", "amount numeric(38,38) not null")]), 2);
    let amounts = scan("prices", None);
    let law = finite_law("amount");
    let (cx, _) = violated(prices.outcome_in(&amounts, &law, InputDomain::default()));
    assert_eq!(input_cells(&cx, "prices", "amount"), [numeric_cell("NaN")]);
    assert!(violation_up_to(prices.outcome_in(&amounts, &law, domain), 2).is_none());

    let unique = unique_law(&["amount"], false);
    for (value, admitted) in [
        ("0.99999999999999999999999999999999999999", true),
        ("-0.00000000000000000000000000000000000001", true),
        ("1", false),
        ("0.000000000000000000000000000000000000001", false),
    ] {
        let plan = scan_where("prices", eq(ucol("amount"), numeric_lit(value)));
        let violation = violation_up_to(prices.outcome_in(&plan, &unique, domain), 2);
        let duplicates = violation.map(|(cx, _)| input_cells(&cx, "prices", "amount"));
        assert_eq!(duplicates, admitted.then(|| vec![numeric_cell(value); 2]), "{value}");
    }
}

#[test]
fn symbolic_numeric_parameters_use_the_domains_unconstrained_scale() {
    let input = Parameter { position: NonZeroUsize::MIN, ty: SqlType::Numeric, nullable: false };
    let events = verifier(tables(&[("events", "note int")]), 1);
    let law = not_null_law("note");
    let full = InputDomain::default();
    let whole = full.with_bounded_numeric(38, 0).unwrap();
    let cents = full.with_bounded_numeric(38, 2).unwrap();
    for (domain, value, admitted) in [
        (full, "NaN", true),
        (whole, "NaN", false),
        (whole, "1", true),
        (whole, "0.01", false),
        (cents, "0.01", true),
        (cents, "0.001", false),
    ] {
        let plan = notes_where(eq(ScalarExpression::Parameter(input), numeric_lit(value)));
        let (spec, _) = events.spec(&law).bind_one(&plan);
        let results = verify_with_parameters(&plan, &spec, domain, &[input]).unwrap();
        let [result]: [ClaimResult; 1] = results.try_into().unwrap();
        let violation = violation_up_to(result.outcome, 1);
        let assigned = violation.map(|(cx, _)| cx.parameters[&input.position].clone());
        assert_eq!(assigned, admitted.then(|| numeric_cell(value)), "{domain:?} {value}");
    }
}

type TimestampLiteral = fn(Timestamp) -> ScalarExpression;

const TIMESTAMP_TYPES: [(&str, TimestampLiteral); 2] =
    [("timestamp", timestamp_lit), ("timestamptz", timestamptz_lit)];

fn twentieth_and_twenty_first_centuries() -> InputDomain {
    let (min, max) = (civil_timestamp(1900, 1, 1, 0), civil_timestamp(2100, 1, 1, 0));
    InputDomain::with_finite_timestamp_range(min, max).expect("valid range")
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
    assert!(violation_up_to(narrowed.clone(), 2).is_none(), "{ty} {side}: {narrowed:?}");
    let (cx, _) = violated(typed_events.outcome_in(&plan, &law, InputDomain::POSTGRES));
    let witness = event_instants(&cx).into_iter().find(|at| is_outside(*at) && at.is_finite());
    assert!(witness.is_some(), "{ty}: the witness lies {side}: {cx:?}");
}

#[test]
fn narrowed_timestamps_prove_laws_broken_outside_them_keep_infinities_and_leave_dates_alone() {
    let law = not_null_law("note");
    let plan = notes_where(gt(ucol("at"), timestamp_lit(Timestamp::MAX)));
    let (verification, _) = events("timestamp", 2).spec(&law).bind_one(&plan);
    assert_eq!(
        verify_in_domain(&plan, &verification, InputDomain::POSTGRES),
        verify(&plan, &verification)
    );
    let domain = twentieth_and_twenty_first_centuries();
    let (min, max) = (domain.finite_timestamp_min(), domain.finite_timestamp_max());
    for (ty, literal) in TIMESTAMP_TYPES {
        let infinity = literal(Timestamp::INFINITY);
        let above_max = and(gt(ucol("at"), literal(max)), lt(ucol("at"), infinity));
        assert_broken_only_outside(ty, above_max, |at| max < at, "above the narrowed max");
        let neg_infinity = literal(Timestamp::NEG_INFINITY);
        let below_min = and(lt(ucol("at"), literal(min)), gt(ucol("at"), neg_infinity));
        assert_broken_only_outside(ty, below_min, |at| at < min, "below the narrowed min");
        let typed_events = events(ty, 3);
        let after_max = notes_where(gt(ucol("at"), literal(max)));
        let (cx, _) = violated(typed_events.outcome_in(&after_max, &law, domain));
        assert!(event_instants(&cx).contains(&Timestamp::INFINITY), "{ty}: infinity stays allowed");
        let every_row = notes_where(bool_lit(true));
        let (cx, _) = violated(typed_events.outcome_in(&every_row, &law, domain));
        for at in event_instants(&cx) {
            assert!(!at.is_finite() || (min <= at && at <= max), "{ty}: {at} escapes the range");
        }
    }

    let after_2100 = civil_date(2100, 1, 2);
    let finite_after =
        and(gt(ucol("day"), date_lit(after_2100)), lt(ucol("day"), date_lit(Date::INFINITY)));
    let days = verifier(tables(&[("events", "note int, day date not null")]), 2);
    for input_domain in [InputDomain::POSTGRES, domain] {
        let outcome = days.outcome_in(&notes_where(finite_after.clone()), &law, input_domain);
        assert!(matches!(outcome, Outcome::Violated { .. }), "dates keep their range: {outcome:?}");
    }
}
