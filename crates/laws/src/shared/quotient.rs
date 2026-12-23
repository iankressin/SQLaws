use sqlws_ir::{Decimal, Numeric};

use crate::shared::world::WorldError;

const DIGITS: i64 = 4;
const SIGNIFICANT_DIGITS: i64 = 16;
const MAX_SCALE: i64 = 1000;

/// Divides as `PostgreSQL` does when the larger display scale of the operands is `scale`.
// PostgreSQL: NaN / 0 is NaN. Every other number raises an error over zero.
pub(crate) fn rounded_quotient(
    dividend: &Numeric,
    divisor: &Numeric,
    scale: u16,
) -> Result<Numeric, WorldError> {
    if [dividend, divisor].contains(&&Numeric::NaN) {
        return Ok(Numeric::NaN);
    }
    if *divisor == Numeric::zero() {
        return Err(WorldError::DivisionByZero);
    }
    match (dividend, divisor) {
        (Numeric::Finite(top), Numeric::Finite(bottom)) => {
            divide(top, bottom, scale).map(Numeric::Finite)
        }
        (Numeric::Finite(_), _) => Ok(Numeric::zero()),
        (_, Numeric::Finite(_)) if *divisor < Numeric::zero() => Ok(dividend.negate()),
        (_, Numeric::Finite(_)) => Ok(dividend.clone()),
        _ => Ok(Numeric::NaN),
    }
}

fn divide(dividend: &Decimal, divisor: &Decimal, scale: u16) -> Result<Decimal, WorldError> {
    let overflow = |_| WorldError::Overflow;
    let (top, bottom) = (Digits::of(dividend), Digits::of(divisor));
    let ((weight, leading), (other_weight, other_leading)) = (top.leading(), bottom.leading());
    // PostgreSQL: keeps 16 significant digits, estimating the quotient's weight from the first
    // nonzero base-10000 digits. Equal digits lower the estimate by one.
    let estimate = weight - other_weight - i64::from(leading <= other_leading);
    let places = (SIGNIFICANT_DIGITS - DIGITS * estimate).max(i64::from(scale)).min(MAX_SCALE);
    let shift = places + 1 + bottom.fraction - top.fraction;
    let zeros = |count: i64| "0".repeat(usize::try_from(count).unwrap_or(0));
    let bottom_units = format!("{}{}", bottom.text, zeros(-shift));
    let bottom_units = bottom_units.parse::<u128>().map_err(|_| WorldError::Overflow)?;
    let (mut remainder, mut digits) = (0_u128, String::new());
    for digit in format!("{}{}", top.text, zeros(shift)).bytes() {
        let shifted = remainder.checked_mul(10).ok_or(WorldError::Overflow)?;
        let current = shifted.checked_add(u128::from(digit - b'0')).ok_or(WorldError::Overflow)?;
        digits.push_str(&(current / bottom_units).to_string());
        remainder = current % bottom_units;
    }
    let length = i64::try_from(digits.len()).map_err(|_| WorldError::Overflow)?;
    Decimal::from_parts(top.negative != bottom.negative, &digits, length - places - 1)
        .and_then(|exact| exact.round_to_scale(i16::try_from(places).unwrap_or(i16::MAX)))
        .map_err(overflow)
}

struct Digits {
    negative: bool,
    text: String,
    fraction: i64,
}

impl Digits {
    fn of(value: &Decimal) -> Self {
        let (units, _) = value.to_rational_parts();
        let text = units.trim_start_matches('-').to_owned();
        let fraction = i64::from(value.fractional_digits());
        Self { negative: text.len() < units.len(), text, fraction }
    }

    /// The weight and value of the first nonzero base-10000 digit.
    fn leading(&self) -> (i64, u32) {
        let integer_digits = i64::try_from(self.text.len()).unwrap_or(i64::MAX) - self.fraction;
        let weight = (integer_digits - 1).div_euclid(DIGITS);
        let padded = self.text.bytes().chain(std::iter::repeat(b'0'));
        let first = (DIGITS * weight..integer_digits).zip(padded);
        (weight, first.fold(0, |value, (_, digit)| value * 10 + u32::from(digit - b'0')))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numeric(text: &str) -> Numeric {
        Numeric::parse_output(text).unwrap()
    }

    #[test]
    fn numeric_quotients_match_postgresql_16() {
        for (dividend, divisor, scale, expected) in [
            ("7", "-2", 0, "-3.5"),
            ("-7", "-3", 0, "2.3333333333333333"),
            ("0", "-3", 2, "0"),
            ("1", "3", 2, "0.33333333333333333333"),
            ("19.99", "-7.5", 2, "-2.6653333333333333"),
            ("1", "0.00003", 5, "33333.333333333333"),
            ("3", "0.00000009", 8, "33333333.333333333333"),
            ("123456789012345678", "0.007", 3, "17636684144620811142.857"),
            ("2", "10001", 0, "0.00019998000199980002"),
            ("0.01", "99999999999999999999999", 2, "0.0000000000000000000000001"),
            ("1.00000000000000000001", "-2", 20, "-0.50000000000000000001"),
            ("-1.00000000000000000001", "0.4", 20, "-2.50000000000000000003"),
            ("NaN", "0", 0, "NaN"),
            ("1", "NaN", 0, "NaN"),
            ("Infinity", "-Infinity", 0, "NaN"),
            ("-5", "-Infinity", 0, "0"),
            ("Infinity", "-3", 0, "-Infinity"),
            ("-Infinity", "0.5", 1, "-Infinity"),
        ] {
            let actual = rounded_quotient(&numeric(dividend), &numeric(divisor), scale);
            assert_eq!(actual, Ok(numeric(expected)), "{dividend} / {divisor} at scale {scale}");
        }
        for dividend in ["1", "0", "Infinity", "-Infinity"] {
            let actual = rounded_quotient(&numeric(dividend), &Numeric::zero(), 0);
            assert_eq!(actual, Err(WorldError::DivisionByZero), "{dividend} / 0");
        }
        let wide = numeric("340282366920938463463374607431768211456");
        assert_eq!(rounded_quotient(&numeric("1"), &wide, 0), Err(WorldError::Overflow));
    }
}
