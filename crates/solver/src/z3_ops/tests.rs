use crate::test_support::*;

use super::{pow10_int, real_zero, z3_and, z3_or, z3_sum_ints, z3_sum_reals};

const BOOL_FOLDS: [(&[bool], bool, bool); 5] = [
    (&[], true, false),
    (&[true, true], true, true),
    (&[true, false, true], false, true),
    (&[false, false], false, false),
    (&[false, true, false], false, true),
];

const INT_SUMS: [(&[i64], i64); 3] = [(&[], 0), (&[4, -9], -5), (&[1, 2, 7], 10)];

#[test]
fn folds_handle_empty_singleton_and_multiple_terms_pow10_is_one_numeral_and_z3_solves_models() {
    for (bits, all, any) in BOOL_FOLDS {
        let terms: Vec<_> = bits.iter().map(|&bit| Bool::from_bool(bit)).collect();
        assert_eq!(eval_z3_bool(&z3_and(&terms)), all, "AND {bits:?}");
        assert_eq!(eval_z3_bool(&z3_or(&terms)), any, "OR {bits:?}");
    }
    for (values, sum) in INT_SUMS {
        let terms: Vec<_> = values.iter().map(|&value| Int::from_i64(value)).collect();
        assert!(eval_z3_bool(&z3_sum_ints(&terms).eq(sum)), "SUM {values:?} = {sum}");
    }
    let [lhs, mid, rhs] = ["lhs", "mid", "rhs"].map(Bool::new_const);
    assert_eq!(z3_and(std::slice::from_ref(&lhs)).to_string(), lhs.to_string());
    assert_eq!(z3_or(std::slice::from_ref(&lhs)).to_string(), lhs.to_string());
    let bools = [lhs.clone(), mid.clone(), rhs.clone()];
    assert_unsat([z3_and(&bools).eq(Bool::and(&[&lhs, &mid, &rhs])).not()]);
    assert_unsat([z3_or(&bools).eq(Bool::or(&[&lhs, &mid, &rhs])).not()]);
    let [first, second, third] = ["first", "second", "third"].map(Int::new_const);
    assert_eq!(z3_sum_ints(std::slice::from_ref(&first)).to_string(), first.to_string());
    let ints = [first.clone(), second.clone(), third.clone()];
    assert_unsat([z3_sum_ints(&ints).eq(Int::add(&[&first, &second, &third])).not()]);
    assert_unsat([z3_sum_reals(&[]).eq(real_zero()).not()]);
    let halves = [Real::from_rational(1, 2), Real::from_rational(-3, 2), Real::from_rational(5, 4)];
    assert_unsat([z3_sum_reals(&halves).eq(Real::from_rational(1, 4)).not()]);
    for exponent in [0_u32, 1, 2, 17, 18, 38, 16_383] {
        let expected = format!("1{}", "0".repeat(usize::try_from(exponent).expect("small")));
        assert_eq!(pow10_int(exponent).to_string(), expected);
    }
    let x = Int::new_const("x");
    let solver = Solver::new();
    solver.assert(Bool::and(&[x.gt(0), x.lt(2)]));
    assert_eq!(solver.check(), SatResult::Sat);
    let model_x = solver.get_model().and_then(|model| model.eval(&x, true));
    assert_eq!(model_x.and_then(|value| value.as_i64()), Some(1));
}
