//! Quotients and remainders. A constant divisor keeps the arithmetic linear, so its result is
//! exact. Any other divisor depends on [`Divisors`].

use std::cell::RefCell;
use std::collections::BTreeMap;

use sqlws_ir::{Decimal, Numeric};
use z3::ast::{Ast, Bool, Int, Real};
use z3::{FuncDecl, Model, Sort};

use crate::error::{Result, SolverError};
use crate::extract::{constant_decimal, model_decimal};
use crate::rounding::rounded_quotient;
use crate::sym::{NumericKind, SymInt, SymNumeric, SymNumericVal, numeric_literal_val};
use crate::z3_ops::{real_zero, z3_or};

/// Divisors that show most differences between two quotients.
const COMMON_DIVISORS: [&str; 10] = ["1", "-1", "2", "-2", "3", "-3", "4", "5", "10", "0.5"];

/// The values a divisor that is not a constant can take.
#[derive(Clone, Debug)]
pub(crate) enum Divisors {
    /// Every value. Each result is an unknown function of both operands, with the facts that hold
    /// for every real quotient.
    Any,
    /// Zero, these values and [`COMMON_DIVISORS`]. Each result is exact, and NULL over zero.
    Listed(Vec<Decimal>),
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Whole {
    Quotient,
    Remainder,
}

pub(crate) struct Divisions<'a> {
    divisors: &'a Divisors,
    constraints: RefCell<Vec<Bool>>,
    unknown: RefCell<Vec<Real>>,
}

impl<'a> Divisions<'a> {
    pub(crate) fn new(divisors: &'a Divisors) -> Self {
        Self { divisors, constraints: RefCell::default(), unknown: RefCell::default() }
    }

    pub(crate) const fn are_exact(&self) -> bool {
        matches!(self.divisors, Divisors::Listed(_))
    }

    /// What must hold for the results to have the values of [`Divisors`].
    pub(crate) fn constraints(&self) -> Vec<Bool> {
        self.constraints.borrow().clone()
    }

    /// The nonzero values that `model` gives to divisors that are not constants.
    pub(crate) fn chosen_divisors(&self, model: &Model) -> Result<Vec<Decimal>> {
        let mut chosen = BTreeMap::new();
        for divisor in &*self.unknown.borrow() {
            if let Some(value) = model_decimal(model, divisor)?
                && !value.is_zero()
            {
                chosen.insert(value.to_string(), value);
            }
        }
        Ok(chosen.into_values().collect())
    }

    // PostgreSQL: a NULL operand gives NULL, even over zero.
    pub(super) fn integers(&self, op: Whole, left: &SymInt, right: &SymInt) -> Result<SymInt> {
        let (dividend, divisor) = (&left.val, &right.val);
        let is_null = Bool::or(&[&left.is_null, &right.is_null]);
        let exact = |constant: &Decimal| op.truncated(dividend, constant);
        let by = Real::from_int(divisor);
        if let Some(constant) = constant_decimal(&by)?.filter(|constant| !constant.is_zero()) {
            return Ok(SymInt { is_null, val: exact(&constant)? });
        }
        let Divisors::Listed(listed) = self.divisors else {
            let val = apply(op.name(), [dividend, divisor], &Sort::int());
            let val = val.as_int().ok_or_else(|| SolverError::invariant("integer quotient"))?;
            let [a, b, value] = [dividend, divisor, &val].map(Real::from_int);
            self.state(op.facts(&a, &b, &value));
            self.record(by);
            return Ok(SymInt { is_null, val });
        };
        let zero = by.eq(real_zero());
        let other = Bool::or(&[&zero, &right.is_null]);
        let listed = candidates(listed, 0);
        let val = self.choose(&by, &listed, (other, Int::from_i64(0)), exact)?;
        Ok(SymInt { is_null: Bool::or(&[&is_null, &zero]), val })
    }

    pub(super) fn numerics(
        &self,
        scale: u16,
        left: &SymNumeric,
        right: &SymNumeric,
    ) -> Result<SymNumeric> {
        let (dividend, divisor) = (&left.val, &right.val);
        let is_null = Bool::or(&[&left.is_null, &right.is_null]);
        let exact = |constant: &Decimal| rounded_quotient(&dividend.finite, constant, scale, None);
        let finite = divisor.is_kind(NumericKind::Finite);
        let by = &divisor.finite;
        let constant = constant_decimal(by)?.filter(|constant| !constant.is_zero());
        if let Some(constant) = constant {
            let val = divided(dividend, divisor, &exact(&constant)?);
            return Ok(SymNumeric { is_null, val });
        }
        let Divisors::Listed(listed) = self.divisors else {
            let name = format!("quotient_{scale}");
            let value = apply(name, [&dividend.finite, by], &Sort::real());
            let value = value.as_real();
            let value = value.ok_or_else(|| SolverError::invariant("numeric quotient"))?;
            self.state(quotient_facts(&dividend.finite, by, &value));
            self.record(by.clone());
            return Ok(SymNumeric { is_null, val: divided(dividend, divisor, &value) });
        };
        let zero = Bool::and(&[&finite, &by.eq(real_zero())]);
        let other = Bool::or(&[&zero, &finite.not(), &right.is_null]);
        let listed = candidates(listed, scale);
        let value = self.choose(by, &listed, (other, real_zero()), exact)?;
        // PostgreSQL: NaN / 0 is NaN. Every other number raises an error over zero.
        let raises = Bool::and(&[&zero, &dividend.is_kind(NumericKind::NaN).not()]);
        let is_null = Bool::or(&[&is_null, &raises]);
        Ok(SymNumeric { is_null, val: divided(dividend, divisor, &value) })
    }

    /// The exact result for each listed divisor, or `otherwise` where no result matters.
    fn choose<T: Ast>(
        &self,
        divisor: &Real,
        listed: &[Decimal],
        (other, otherwise): (Bool, T),
        exact: impl Fn(&Decimal) -> Result<T>,
    ) -> Result<T> {
        let mut result = otherwise;
        let mut allowed = vec![other];
        for constant in listed {
            let value = numeric_literal_val(&Numeric::Finite(constant.clone()))?.finite;
            let chosen = divisor.eq(&value);
            result = chosen.ite(&exact(constant)?, &result);
            allowed.push(chosen);
        }
        self.state([z3_or(&allowed)]);
        Ok(result)
    }

    fn state(&self, facts: impl IntoIterator<Item = Bool>) {
        let mut constraints = self.constraints.borrow_mut();
        for fact in facts {
            if !constraints.contains(&fact) {
                constraints.push(fact);
            }
        }
    }

    fn record(&self, divisor: Real) {
        let mut unknown = self.unknown.borrow_mut();
        if !unknown.contains(&divisor) {
            unknown.push(divisor);
        }
    }
}

impl Whole {
    const fn name(self) -> &'static str {
        match self {
            Self::Quotient => "quotient",
            Self::Remainder => "remainder",
        }
    }

    // PostgreSQL: an integer quotient drops the fraction. A remainder has the dividend's sign.
    fn truncated(self, dividend: &Int, divisor: &Decimal) -> Result<Int> {
        let (units, _) = divisor.to_rational_parts();
        let size = units.trim_start_matches('-').parse::<Int>();
        let size = size.map_err(|()| SolverError::invariant("integer divisor"))?;
        let positive = |dividend: &Int| match self {
            Self::Quotient => dividend / &size,
            Self::Remainder => dividend.modulo(&size),
        };
        let value = dividend
            .ge(Int::from_i64(0))
            .ite(&positive(dividend), &positive(&dividend.unary_minus()).unary_minus());
        let flips = units.starts_with('-') && matches!(self, Self::Quotient);
        Ok(if flips { value.unary_minus() } else { value })
    }

    fn facts(self, dividend: &Real, divisor: &Real, value: &Real) -> Vec<Bool> {
        match self {
            Self::Quotient => quotient_facts(dividend, divisor, value),
            Self::Remainder => remainder_facts(dividend, divisor, value),
        }
    }
}

fn candidates(listed: &[Decimal], scale: u16) -> Vec<Decimal> {
    let common = COMMON_DIVISORS.iter().filter_map(|text| Decimal::from_plain_str(text).ok());
    let mut divisors: Vec<Decimal> = Vec::new();
    for divisor in common.chain(listed.iter().cloned()) {
        if divisor.fractional_digits() <= u32::from(scale) && !divisors.contains(&divisor) {
            divisors.push(divisor);
        }
    }
    divisors
}

fn apply<T: Ast>(
    name: impl Into<z3::Symbol>,
    [dividend, divisor]: [&T; 2],
    sort: &Sort,
) -> z3::ast::Dynamic {
    FuncDecl::new(name, &[sort, sort], sort).apply(&[dividend, divisor])
}

/// The result of a division whose finite operands have the quotient `value`.
// PostgreSQL: an infinity over a finite number keeps its size and takes both signs. A finite
// number over an infinity is zero. Two infinities give NaN.
fn divided(dividend: &SymNumericVal, divisor: &SymNumericVal, value: &Real) -> SymNumericVal {
    let is = |number: &SymNumericVal, kind| number.is_kind(kind);
    let finite = [dividend, divisor].map(|number| is(number, NumericKind::Finite));
    let nan = [dividend, divisor].map(|number| is(number, NumericKind::NaN));
    let either_finite = Bool::or(&finite);
    let is_nan = Bool::or(&[&z3_or(&nan), &either_finite.not()]);
    let [dividend_finite, _] = &finite;
    let infinity = divisor.finite.lt(real_zero()).ite(&dividend.negate().kind, &dividend.kind);
    let number = dividend_finite.ite(&NumericKind::Finite.ast(), &infinity);
    SymNumericVal {
        kind: is_nan.ite(&NumericKind::NaN.ast(), &number),
        finite: Bool::and(&finite).ite(value, &real_zero()),
    }
}

/// Facts about a quotient that dropping the fraction and rounding to at least the dividend's
/// places both keep.
fn quotient_facts(dividend: &Real, divisor: &Real, quotient: &Real) -> Vec<Bool> {
    let (zero, one) = (real_zero(), Real::from_rational(1, 1));
    let negated = dividend.unary_minus();
    let positive =
        Bool::and(&[&dividend.ge(&zero), &quotient.le(dividend), &quotient.ge(&negated)]);
    let negative =
        Bool::and(&[&dividend.le(&zero), &quotient.ge(dividend), &quotient.le(&negated)]);
    let nonzero = divisor.eq(&zero).not();
    let at_least_one = Bool::or(&[&divisor.ge(&one), &divisor.le(one.unary_minus())]);
    vec![
        Bool::and(&[&nonzero, &dividend.eq(divisor)]).implies(quotient.eq(&one)),
        divisor.eq(&one).implies(quotient.eq(dividend)),
        divisor.eq(one.unary_minus()).implies(quotient.eq(&negated)),
        same_sign(dividend, divisor).implies(quotient.ge(&zero)),
        same_sign(&negated, divisor).implies(quotient.le(&zero)),
        at_least_one.implies(Bool::or(&[&positive, &negative])),
    ]
}

fn remainder_facts(dividend: &Real, divisor: &Real, remainder: &Real) -> Vec<Bool> {
    let zero = real_zero();
    let within = |low: &Real, high: &Real| Bool::and(&[&remainder.ge(low), &remainder.le(high)]);
    let inside = |size: &Real| Bool::and(&[&remainder.lt(size), &remainder.gt(size.unary_minus())]);
    let nonzero = divisor.eq(&zero).not();
    vec![
        divisor.gt(&zero).implies(inside(divisor)),
        divisor.lt(&zero).implies(inside(&divisor.unary_minus())),
        Bool::and(&[&nonzero, &dividend.ge(&zero)]).implies(within(&zero, dividend)),
        Bool::and(&[&nonzero, &dividend.le(&zero)]).implies(within(dividend, &zero)),
    ]
}

/// Whether the divisor is not zero and no operand has the opposite sign.
fn same_sign(dividend: &Real, divisor: &Real) -> Bool {
    let zero = real_zero();
    Bool::or(&[
        &Bool::and(&[&dividend.ge(&zero), &divisor.gt(&zero)]),
        &Bool::and(&[&dividend.le(&zero), &divisor.lt(&zero)]),
    ])
}

#[cfg(test)]
mod tests;
