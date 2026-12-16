use sqlws_ir::numeric::MAX_INTEGER_DIGITS;

use crate::test_support::*;

use super::{Encoded, Engine};

#[test]
fn magnitude_refinement_bounds_numeric_cells_of_law_probes() {
    let free = Real::new_const("free");
    let cell = SymNumericVal { kind: NumericKind::Finite.ast(), finite: free.clone() };
    let row = sym_row(true, vec![SymVal::Numeric(SymNumeric::non_null(cell))]);
    let probe = sym_table(vec![col_meta(None, "total", SqlType::Numeric)], vec![row]);
    let output = sym_table(Vec::new(), Vec::new());
    let encoded = Encoded { inputs: SymInputs::new(), output, probes: vec![probe] };
    let (plan, catalog) = (scan("orders"), Catalog::default());
    let engine = Engine::new(&plan, &catalog, &[], OutputSchema::default(), InputDomain::POSTGRES);
    let limit = Real::from_int(&pow10_int(MAX_INTEGER_DIGITS));
    let widest = Real::sub(&[&limit, &Real::from_rational(1, 2)]);
    for (needed, value, expected) in [
        (DecimalRefinement::Scale, limit.clone(), SatResult::Sat),
        (DecimalRefinement::ScaleAndMagnitude, limit.clone(), SatResult::Unsat),
        (DecimalRefinement::ScaleAndMagnitude, widest, SatResult::Sat),
    ] {
        let constraints = engine.refinement_constraints(&encoded, needed).unwrap();
        assert_eq!(check(&constraints, [free.eq(&value)]), expected, "{needed:?}");
    }
}
