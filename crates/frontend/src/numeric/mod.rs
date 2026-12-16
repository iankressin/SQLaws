mod cursor;
mod parse;
mod radix;
#[cfg(test)]
mod tests;

use std::fmt;

use sqlws_ir::{
    Numeric, NumericFieldOverflow, NumericParseError, NumericTypmod, NumericTypmodError,
};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum IntegerTarget {
    SmallInt,
    Int,
    BigInt,
}

impl fmt::Display for IntegerTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SmallInt => "smallint",
            Self::Int => "integer",
            Self::BigInt => "bigint",
        })
    }
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum NumericError {
    #[error("invalid input syntax for type numeric: \"{input}\"")]
    InvalidSyntax { input: String },

    #[error("value overflows numeric format")]
    Overflow,

    #[error("{0}")]
    FieldOverflow(#[from] NumericFieldOverflow),

    #[error("{0}")]
    InvalidTypmod(#[from] NumericTypmodError),

    #[error("{target} out of range")]
    IntegerOutOfRange { target: IntegerTarget },

    #[error("cannot convert NaN to {target}")]
    NaNToInteger { target: IntegerTarget },

    #[error("cannot convert infinity to {target}")]
    InfinityToInteger { target: IntegerTarget },
}

/// Parses a `PostgreSQL` 16 `numeric` input string the way `numeric_in` does without a type
/// modifier: surrounding whitespace, a sign, digit-separating underscores, an exponent,
/// `0x`/`0o`/`0b` integers, `NaN`, and `Infinity` or `inf`.
pub(crate) fn parse_numeric(input: &str) -> Result<Numeric, NumericError> {
    parse::numeric_in(input).map_err(|err| match err {
        NumericParseError::InvalidSyntax => NumericError::InvalidSyntax { input: input.to_owned() },
        NumericParseError::Overflow => NumericError::Overflow,
    })
}

/// Rounds finite values to `typmod.scale()` and enforces `typmod`'s range.
///
/// # Errors
/// Returns [`NumericError::FieldOverflow`] if `value` is infinite or overflows `typmod`.
pub(crate) fn apply_typmod(
    value: &Numeric,
    typmod: NumericTypmod,
) -> Result<Numeric, NumericError> {
    value.apply_typmod(typmod).map_err(NumericError::FieldOverflow)
}

/// Casts a `numeric` literal to a fixed-width integer, rounding half away from zero.
pub(crate) fn cast_numeric_to_integer(
    value: &Numeric,
    target: IntegerTarget,
) -> Result<i64, NumericError> {
    let decimal = match value {
        Numeric::NaN => return Err(NumericError::NaNToInteger { target }),
        Numeric::Infinity | Numeric::NegInfinity => {
            return Err(NumericError::InfinityToInteger { target });
        }
        Numeric::Finite(decimal) => decimal,
    };
    let out_of_range = || NumericError::IntegerOutOfRange { target };
    let rounded = decimal.round_to_scale(0).map_err(|_| out_of_range())?;
    let integer = rounded.to_i128_if_integer().ok_or_else(out_of_range)?;
    let narrowed = match target {
        IntegerTarget::SmallInt => i16::try_from(integer).map(i64::from).ok(),
        IntegerTarget::Int => i32::try_from(integer).map(i64::from).ok(),
        IntegerTarget::BigInt => i64::try_from(integer).ok(),
    };
    narrowed.ok_or_else(out_of_range)
}
