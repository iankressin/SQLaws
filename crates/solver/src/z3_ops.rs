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
mod tests;
