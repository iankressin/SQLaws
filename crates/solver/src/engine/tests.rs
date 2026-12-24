use sqlws_ir::numeric::MAX_INTEGER_DIGITS;

use crate::encode::{alloc_input_tables, decimal_refinement_constraints};
use crate::test_support::*;
use crate::z3_ops::{z3_or, z3_sum_reals};

use super::{Encoded, Engine, law_outcome, mentions_rounding, rounding_limit_domain};
use std::collections::BTreeMap;

#[test]
fn decimal_refinement_constraints_and_engine_refinement_constraints_bound_digits_then_magnitude() {
    let free = Real::new_const("free");
    let cell = SymNumericVal::finite(free.clone(), None);
    let cells = [(String::from("free"), &cell)];
    let check_free = |constraints: &[Bool], value: &Real| check(constraints, [free.eq(value)]);
    let constraints = decimal_refinement_constraints(&cells, DecimalRefinement::Scale);
    assert_eq!(constraints.len(), 1);
    let power_of_ten = |zeros: usize| format!("1{}", "0".repeat(zeros));
    let one_over_power_of_ten =
        |zeros| Real::from_rational_str("1", &power_of_ten(zeros)).expect("rational");
    for (value, expected) in [
        (Real::from_rational(1, 2), SatResult::Sat),
        (one_over_power_of_ten(16_383), SatResult::Sat),
        (one_over_power_of_ten(16_384), SatResult::Unsat),
        (Real::from_rational_str(&power_of_ten(1_000), "1").expect("rational"), SatResult::Sat),
        (Real::from_rational(1, 3), SatResult::Unsat),
    ] {
        assert_eq!(check_free(&constraints, &value), expected, "{value}");
    }
    let constraints = decimal_refinement_constraints(&cells, DecimalRefinement::ScaleAndMagnitude);
    assert_eq!(constraints.len(), 2);
    let limit = Real::from_int(&pow10_int(MAX_INTEGER_DIGITS));
    let half = Real::from_rational(1, 2);
    let (lowest, widest) = (Real::sub(&[&half, &limit]), Real::sub(&[&limit, &half]));
    for (value, expected) in [
        (lowest, SatResult::Sat),
        (limit.clone(), SatResult::Unsat),
        (limit.unary_minus(), SatResult::Unsat),
    ] {
        assert_eq!(check_free(&constraints[1..], &value), expected);
    }
    let row = sym_row(true, vec![SymVal::Numeric(SymNumeric::non_null(cell.clone()))]);
    let probe = sym_table(vec![col_meta(None, "total", SqlType::Numeric)], vec![row]);
    let output = sym_table(Vec::new(), Vec::new());
    let encoded = Encoded {
        inputs: SymInputs::new(),
        parameters: BTreeMap::new(),
        output,
        probes: vec![probe],
        rounds_products: false,
        recent_times: Vec::new(),
    };
    let (plan, catalog) = (scan("orders"), Catalog::default());
    let engine = Engine::new(&plan, &catalog, &[], OutputSchema::default(), InputDomain::POSTGRES);
    for (needed, value, expected) in [
        (DecimalRefinement::Scale, limit.clone(), SatResult::Sat),
        (DecimalRefinement::ScaleAndMagnitude, limit.clone(), SatResult::Unsat),
        (DecimalRefinement::ScaleAndMagnitude, widest, SatResult::Sat),
    ] {
        let constraints = engine.refinement_constraints(&encoded, needed).unwrap();
        assert_eq!(check_free(&constraints, &value), expected, "{needed:?}");
    }
}

type Pair = (Bool, SymNumericVal, SymNumericVal);

#[derive(Debug, Eq, PartialEq)]
enum Verdict {
    Proven,
    Violated,
    Inconclusive,
}

fn verdict(columns: &str, bound: usize, violation: fn(&[Pair]) -> Bool) -> Verdict {
    let catalog = tables(&[("t", columns)]);
    let (inputs, constraints) = alloc_input_tables(&catalog, bound, InputDomain::POSTGRES);
    let numeric = |val: &SymVal| val.to_numeric().expect("numeric operand").val;
    let rows: Vec<Pair> = inputs[&TableName::public("t")]
        .rows
        .iter()
        .map(|row| (row.present.clone(), numeric(&row.vals[0]), numeric(&row.vals[1])))
        .collect();
    let present = violation(&rows);
    let solver = Solver::new();
    constraints.iter().chain([&present]).for_each(|constraint| solver.assert(constraint));
    let rounds_products = mentions_rounding(&solver);
    if rounds_products {
        solver.assert(rounding_limit_domain());
    }
    let probe = sym_table(Vec::new(), vec![SymRow { present, vals: Vec::new() }]);
    let encoded = Encoded {
        inputs,
        parameters: BTreeMap::new(),
        output: sym_table(Vec::new(), Vec::new()),
        probes: vec![probe],
        rounds_products,
        recent_times: Vec::new(),
    };
    let plan = scan("t");
    let engine = Engine::new(&plan, &catalog, &[], OutputSchema::default(), InputDomain::POSTGRES);
    match engine.find_violation(&solver, &encoded, &TextDomain::from_plans([])) {
        Ok(None) => Verdict::Proven,
        Ok(Some(_)) => Verdict::Violated,
        Err(SolverError::Inconclusive { .. } | SolverError::SolverUnknown { .. }) => {
            Verdict::Inconclusive
        }
        Err(error) => panic!("{columns} at bound {bound}: {error}"),
    }
}

fn product(left: &SymNumericVal, right: &SymNumericVal) -> SymNumericVal {
    left.mul(right).expect("product")
}

fn any_row(rows: &[Pair], holds: impl Fn(&SymNumericVal, &SymNumericVal) -> Bool) -> Bool {
    let hits = rows.iter().map(|(present, x, y)| Bool::and(&[present, &holds(x, y)]));
    z3_or(&hits.collect::<Vec<_>>())
}

fn total(rows: &[Pair], value: impl Fn(&SymNumericVal, &SymNumericVal) -> SymNumericVal) -> Real {
    let terms = rows.iter().map(|(present, x, y)| present.ite(&value(x, y).finite, &real_zero()));
    z3_sum_reals(&terms.collect::<Vec<_>>())
}

fn finite(value: &SymNumericVal) -> Bool {
    value.is_kind(NumericKind::Finite)
}

fn finite_operands_give_another_kind(rows: &[Pair]) -> Bool {
    any_row(rows, |x, y| Bool::and(&[&finite(x), &finite(y), &finite(&product(x, y)).not()]))
}

fn not_finite(rows: &[Pair]) -> Bool {
    any_row(rows, |x, y| finite(&product(x, y)).not())
}

fn order_matters(rows: &[Pair]) -> Bool {
    any_row(rows, |x, y| product(x, y).equals(&product(y, x)).not())
}

fn sums_differ(rows: &[Pair]) -> Bool {
    total(rows, |x, _| x.clone()).eq(total(rows, product)).not()
}

fn negative_total_of_nonnegative_operands(rows: &[Pair]) -> Bool {
    let zero = real_zero();
    let negative = any_row(rows, |x, y| Bool::or(&[&x.finite.lt(&zero), &y.finite.lt(&zero)]));
    Bool::and(&[&negative.not(), &total(rows, product).lt(&zero)])
}

fn two_rows_share_a_product(rows: &[Pair]) -> Bool {
    let mut pairs = Vec::new();
    for (index, (left_present, a, b)) in rows.iter().enumerate() {
        for (right_present, c, d) in &rows[..index] {
            let same = product(a, b).equals(&product(c, d));
            pairs.push(Bool::and(&[left_present, right_present, &same]));
        }
    }
    z3_or(&pairs)
}

fn nonzero_square_is_zero(rows: &[Pair]) -> Bool {
    let zero = real_zero();
    any_row(rows, |x, _| Bool::and(&[&x.finite.eq(&zero).not(), &product(x, x).finite.eq(&zero)]))
}

fn square_is(rows: &[Pair], numerator: i64, denominator: i64) -> Bool {
    any_row(rows, |x, _| product(x, x).finite.eq(Real::from_rational(numerator, denominator)))
}

#[test]
fn products_reach_a_sound_verdict_at_every_bound_up_to_three() {
    use Verdict::{Inconclusive, Proven, Violated};
    type Case = (fn(&[Pair]) -> Bool, [Verdict; 3]);
    let cases: [Case; 7] = [
        (finite_operands_give_another_kind, [Proven, Proven, Proven]),
        (order_matters, [Proven, Proven, Proven]),
        (negative_total_of_nonnegative_operands, [Proven, Proven, Proven]),
        (not_finite, [Proven, Violated, Violated]),
        (sums_differ, [Violated, Violated, Violated]),
        (nonzero_square_is_zero, [Proven, Proven, Inconclusive]),
        (|rows| square_is(rows, 2, 1), [Proven, Proven, Inconclusive]),
    ];
    let columns = ["a int, b int", "a numeric(10,2), b numeric(10,2)", "a numeric, b numeric"];
    for (index, (violation, expected)) in cases.iter().enumerate() {
        for (columns, expected) in columns.iter().zip(expected) {
            for bound in 1..=3 {
                let actual = verdict(columns, bound, *violation);
                assert_eq!(&actual, expected, "case {index}: {columns} at bound {bound}");
            }
        }
    }
    for columns in columns {
        for (bound, expected) in [(1, Proven), (2, Violated), (3, Violated)] {
            let actual = verdict(columns, bound, two_rows_share_a_product);
            assert_eq!(actual, expected, "{columns} at bound {bound}");
        }
    }
}

#[test]
fn a_model_that_breaks_its_own_assertions_is_never_a_counterexample() {
    let square_is_nine_quarters: fn(&[Pair]) -> Bool = |rows| square_is(rows, 9, 4);
    for bound in 1..=3 {
        let halves = verdict("a numeric(10,2), b int", bound, square_is_nine_quarters);
        assert_eq!(halves, Verdict::Violated);
        assert_ne!(verdict("a int, b int", bound, square_is_nine_quarters), Verdict::Violated);
    }
}

#[test]
fn only_an_undecided_search_becomes_an_outcome() {
    let reason = || "timeout".to_owned();
    let inconclusive = |reason: &str| Ok(Outcome::Inconclusive { reason: reason.to_owned() });
    for (error, expected) in [
        (SolverError::Inconclusive { reason: reason() }, inconclusive("timeout")),
        (
            SolverError::SolverUnknown { reason: reason() },
            inconclusive("solver returned unknown: timeout"),
        ),
        (SolverError::ModelMissing, Err(SolverError::ModelMissing)),
        (SolverError::PatternLimit, Err(SolverError::PatternLimit)),
        (SolverError::invariant("bug"), Err(SolverError::invariant("bug"))),
    ] {
        assert_eq!(law_outcome(Err(error)), expected);
    }
}
