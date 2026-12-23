//! The rounding of a `PostgreSQL` numeric quotient.

use sqlws_ir::Decimal;
use z3::ast::{Ast, Bool, Int, Real};

use crate::error::{Result, SolverError};
use crate::z3_ops::{pow10_int, real_zero};

const DIGITS: i32 = 4;
const SIGNIFICANT_DIGITS: i32 = 16;
const MAX_SCALE: i32 = 1000;

/// A nonzero constant `±units / 10^places`. `cutoff` is the smallest total whose quotient has
/// weight zero, for the base-10000 `weight` of the divisor itself.
struct Divisor {
    negative: bool,
    units: Int,
    places: i32,
    cutoff: Real,
    weight: i32,
}

impl Divisor {
    fn new(value: &Decimal) -> Result<Self> {
        let invalid = || SolverError::invariant(format!("no rounded quotient over {value}"));
        if value.is_zero() {
            return Err(invalid());
        }
        let (numerator, _) = value.to_rational_parts();
        let digits = numerator.trim_start_matches('-');
        let units = digits.parse::<Int>().map_err(|()| invalid())?;
        let places = i32::try_from(value.fractional_digits()).map_err(|_| invalid())?;
        let length = i32::try_from(digits.len()).map_err(|_| invalid())?;
        let (cutoff, weight) = leading_cutoff(digits, length - places);
        Ok(Self { negative: digits.len() < numerator.len(), units, places, cutoff, weight })
    }
}

/// Divides a multiple of `10^-scale` by a constant with at most `scale` displayed places.
/// `ratio_digits` bounds the quotient's magnitude by `10^ratio_digits` when it is known.
pub(crate) fn rounded_quotient(
    total: &Real,
    divisor: &Decimal,
    scale: u16,
    ratio_digits: Option<i32>,
) -> Result<Real> {
    let divisor = Divisor::new(divisor)?;
    let total = if divisor.negative { -total } else { total.clone() };
    if divisor.places == 0 && divisor.units.as_u64() == Some(1) {
        return Ok(total);
    }
    let minimum = i32::from(scale);
    let magnitude = total.lt(real_zero()).ite(&(-&total), &total);
    let units = &total * pow10_int(u32::from(scale)).to_real();
    let at_scale = |places: i32| {
        let factor = pow10_int((places + divisor.places - minimum).unsigned_abs());
        let rounded = rounded_multiple(&units, &factor, &divisor.units);
        (rounded / pow10_int(places.unsigned_abs()).to_real()).simplify()
    };
    let mut weight = -i32::from(scale.div_ceil(4)) - divisor.weight - 1;
    let mut places = display_scale(weight, minimum);
    let mut rounded = at_scale(places);
    while places > minimum {
        weight += 1;
        // PostgreSQL: The next weight threshold is at least |divisor| × 10^(4 × weight).
        if ratio_digits.is_some_and(|digits| DIGITS * weight >= digits) {
            break;
        }
        let next = display_scale(weight, minimum);
        if next != places {
            let other = at_scale(next);
            if other != rounded {
                let use_next = reaches_weight(&magnitude, &divisor.cutoff, weight);
                rounded = use_next.ite(&other, &rounded);
            }
            places = next;
        }
    }
    Ok(rounded)
}

fn rounded_multiple(units: &Real, factor: &Int, divisor: &Int) -> Real {
    // PostgreSQL: Fixed-scale inputs sum to an integral number of units. With a nonnegative
    // remainder, PostgreSQL rounds half ties up for positive sums and down for negative sums.
    let scaled = units * factor.to_real();
    let residue = factor.modulo(divisor).simplify();
    if residue.as_u64() == Some(0) {
        return scaled / divisor.to_real();
    }
    let remainder = (units.to_int() * residue).modulo(divisor);
    let twice = &remainder * Int::from_u64(2);
    let positive_tie = Bool::and(&[twice.eq(divisor), units.ge(real_zero())]);
    let round_up = Bool::or(&[twice.gt(divisor), positive_tie]);
    let adjustment = round_up.ite(&(divisor - &remainder), &(-&remainder));
    (scaled + adjustment.to_real()) / divisor.to_real()
}

// PostgreSQL: compares the first nonzero base-10000 digits and reduces the quotient
// weight by one on a tie. A count of 10001 therefore has the same cutoff as 19999.
fn leading_cutoff(digits: &str, integer_digits: i32) -> (Real, i32) {
    let weight = (integer_digits - 1).div_euclid(DIGITS);
    let leading = (integer_digits - 1).rem_euclid(DIGITS).unsigned_abs() + 1;
    let padded = digits.bytes().chain(std::iter::repeat(b'0'));
    let first = (0..leading).zip(padded).fold(0, |n, (_, b)| n * 10 + u64::from(b - b'0'));
    let (next, place) = (Int::from_u64(first + 1), pow10_int((DIGITS * weight).unsigned_abs()));
    let cutoff =
        if weight < 0 { next.to_real() / place.to_real() } else { (next * place).to_real() };
    (cutoff, weight)
}

fn reaches_weight(sum: &Real, cutoff: &Real, weight: i32) -> Bool {
    let factor = pow10_int((DIGITS * weight).unsigned_abs()).to_real();
    if weight < 0 { (sum * factor).ge(cutoff) } else { sum.ge(cutoff * factor) }
}

fn display_scale(weight: i32, minimum: i32) -> i32 {
    (SIGNIFICANT_DIGITS - DIGITS * weight).clamp(minimum, MAX_SCALE)
}

#[cfg(test)]
mod tests;
