use sqlws_ir::numeric::MAX_INTEGER_DIGITS;

use crate::encode::decimal_refinement_constraints;
use crate::test_support::*;

use super::{Encoded, Engine};
use std::collections::BTreeMap;

#[test]
fn decimal_refinement_constraints_and_engine_refinement_constraints_bound_digits_then_magnitude() {
    let free = Real::new_const("free");
    let cell = SymNumericVal::finite(free.clone());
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
