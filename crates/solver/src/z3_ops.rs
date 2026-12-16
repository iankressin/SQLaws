use z3::ast::{Ast, Bool, Int, Real};

use crate::error::Result;

fn fold_terms<T: Clone>(terms: &[T], empty: impl FnOnce() -> T, combine: fn(&[T]) -> T) -> T {
    match terms {
        [] => empty(),
        [only] => only.clone(),
        many => combine(many),
    }
}

fn z3_and(terms: &[Bool]) -> Bool {
    fold_terms(terms, || Bool::from_bool(true), Bool::and)
}

pub(crate) fn z3_or(terms: &[Bool]) -> Bool {
    fold_terms(terms, || Bool::from_bool(false), Bool::or)
}

pub(crate) fn z3_sum_ints(terms: &[Int]) -> Int {
    fold_terms(terms, || Int::from_i64(0), Int::add)
}

pub(crate) fn z3_sum_reals(terms: &[Real]) -> Real {
    fold_terms(terms, real_zero, Real::add)
}

pub(crate) fn real_zero() -> Real {
    Real::from_rational(0, 1)
}

pub(crate) fn pow10_int(exponent: u32) -> Int {
    let (mut power, mut square, mut remaining) = (Int::from_i64(1), Int::from_i64(10), exponent);
    while remaining > 0 {
        if remaining % 2 == 1 {
            power = (&power * &square).simplify();
        }
        remaining /= 2;
        if remaining > 0 {
            square = (&square * &square).simplify();
        }
    }
    power
}

pub(crate) fn try_and(terms: impl IntoIterator<Item = Result<Bool>>) -> Result<Bool> {
    Ok(z3_and(&terms.into_iter().collect::<Result<Vec<_>>>()?))
}

#[cfg(test)]
mod tests {
    use z3::ast::{Bool, Int, Real};

    use crate::test_support::{assert_unsat, eval_z3_bool, eval_z3_int};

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
    fn folds_handle_empty_singleton_and_multiple_terms() {
        for (bits, all, any) in BOOL_FOLDS {
            let terms: Vec<_> = bits.iter().map(|&bit| Bool::from_bool(bit)).collect();
            assert_eq!(eval_z3_bool(&z3_and(&terms)), all, "AND {bits:?}");
            assert_eq!(eval_z3_bool(&z3_or(&terms)), any, "OR {bits:?}");
        }
        for (values, sum) in INT_SUMS {
            let terms: Vec<_> = values.iter().map(|&value| Int::from_i64(value)).collect();
            assert_eq!(eval_z3_int(&z3_sum_ints(&terms)), sum, "SUM {values:?}");
        }
        let [lhs, mid, rhs] = ["lhs", "mid", "rhs"].map(Bool::new_const);
        assert_eq!(z3_and(std::slice::from_ref(&lhs)).to_string(), lhs.to_string());
        assert_eq!(z3_or(std::slice::from_ref(&lhs)).to_string(), lhs.to_string());
        let bools = [lhs.clone(), mid.clone(), rhs.clone()];
        assert_unsat(&[&z3_and(&bools).eq(Bool::and(&[&lhs, &mid, &rhs])).not()]);
        assert_unsat(&[&z3_or(&bools).eq(Bool::or(&[&lhs, &mid, &rhs])).not()]);
        let [first, second, third] = ["first", "second", "third"].map(Int::new_const);
        assert_eq!(z3_sum_ints(std::slice::from_ref(&first)).to_string(), first.to_string());
        let ints = [first.clone(), second.clone(), third.clone()];
        assert_unsat(&[&z3_sum_ints(&ints).eq(Int::add(&[&first, &second, &third])).not()]);
        assert_unsat(&[&z3_sum_reals(&[]).eq(real_zero()).not()]);
        let halves =
            [Real::from_rational(1, 2), Real::from_rational(-3, 2), Real::from_rational(5, 4)];
        assert_unsat(&[&z3_sum_reals(&halves).eq(Real::from_rational(1, 4)).not()]);
    }

    #[test]
    fn pow10_int_folds_to_a_single_numeral_for_every_exponent() {
        for exponent in [0_u32, 1, 2, 17, 18, 38] {
            let expected = format!("1{}", "0".repeat(usize::try_from(exponent).expect("small")));
            assert_eq!(pow10_int(exponent).to_string(), expected);
        }
        let finest = pow10_int(16_383).to_string();
        assert_eq!(finest.len(), 16_384);
        assert!(finest.starts_with('1') && finest[1..].bytes().all(|byte| byte == b'0'));
    }
}
