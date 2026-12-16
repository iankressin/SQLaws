use std::cmp::Ordering;
use std::fmt;
use std::ops::Neg;

use serde::de::{Error as _, Unexpected};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Maximum number of digits before the decimal point `PostgreSQL` stores in a `numeric`.
pub const MAX_INTEGER_DIGITS: u32 = 131_072;

/// Maximum number of digits after the decimal point `PostgreSQL` stores in a `numeric`.
pub const MAX_FRACTIONAL_DIGITS: u32 = 16_383;

/// Minimum precision accepted by `numeric(p, s)` in `PostgreSQL`.
pub const MIN_PRECISION: u16 = 1;

/// Maximum precision accepted by `numeric(p, s)` in `PostgreSQL`.
pub const MAX_PRECISION: u16 = 1_000;

/// Minimum scale accepted by `numeric(p, s)` in `PostgreSQL`.
pub const MIN_SCALE: i16 = -1_000;

/// Maximum scale accepted by `numeric(p, s)` in `PostgreSQL`.
pub const MAX_SCALE: i16 = 1_000;

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum NumericTypmodError {
    #[error("NUMERIC precision {0} must be between {MIN_PRECISION} and {MAX_PRECISION}")]
    PrecisionOutOfRange(u64),

    #[error("NUMERIC scale {0} must be between {MIN_SCALE} and {MAX_SCALE}")]
    ScaleOutOfRange(i64),
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum NumericParseError {
    #[error("invalid numeric syntax")]
    InvalidSyntax,

    #[error("value overflows numeric format")]
    Overflow,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, thiserror::Error)]
pub enum NumericFieldOverflow {
    #[error(
        "numeric field overflow: A field with precision {}, scale {} cannot hold an infinite value.",
        .0.precision(),
        .0.scale()
    )]
    Infinite(NumericTypmod),

    #[error(
        "numeric field overflow: A field with precision {}, scale {} must round to an absolute value less than {}.",
        .0.precision(),
        .0.scale(),
        .0.magnitude_limit_display()
    )]
    Magnitude(NumericTypmod),
}

#[derive(Deserialize)]
struct RawNumericTypmod {
    precision: u16,
    scale: i16,
}

/// Precision and scale modifier on a `PostgreSQL` `numeric(p, s)` column or cast.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "RawNumericTypmod")]
pub struct NumericTypmod {
    precision: u16,
    scale: i16,
}

impl NumericTypmod {
    /// # Errors
    /// Returns [`NumericTypmodError`] if `precision` is outside `1..=1000` or `scale` is outside
    /// `-1000..=1000`.
    pub fn new(precision: u16, scale: i16) -> Result<Self, NumericTypmodError> {
        Self::from_raw(u64::from(precision), i64::from(scale))
    }

    /// # Errors
    /// Returns [`NumericTypmodError`] if `precision` is outside `1..=1000` or `scale` is outside
    /// `-1000..=1000`.
    pub fn from_raw(precision: u64, scale: i64) -> Result<Self, NumericTypmodError> {
        if !(u64::from(MIN_PRECISION)..=u64::from(MAX_PRECISION)).contains(&precision) {
            return Err(NumericTypmodError::PrecisionOutOfRange(precision));
        }
        if !(i64::from(MIN_SCALE)..=i64::from(MAX_SCALE)).contains(&scale) {
            return Err(NumericTypmodError::ScaleOutOfRange(scale));
        }
        let Ok(precision) = u16::try_from(precision) else {
            return Err(NumericTypmodError::PrecisionOutOfRange(precision));
        };
        let Ok(scale) = i16::try_from(scale) else {
            return Err(NumericTypmodError::ScaleOutOfRange(scale));
        };
        Ok(Self { precision, scale })
    }

    #[must_use]
    pub const fn precision(self) -> u16 {
        self.precision
    }

    #[must_use]
    pub const fn scale(self) -> i16 {
        self.scale
    }

    #[must_use]
    pub fn max_integer_digits(self) -> i32 {
        i32::from(self.precision) - i32::from(self.scale)
    }

    #[must_use]
    pub fn magnitude_limit_display(self) -> String {
        let limit = self.max_integer_digits();
        if limit == 0 { String::from("1") } else { format!("10^{limit}") }
    }
}

impl TryFrom<RawNumericTypmod> for NumericTypmod {
    type Error = NumericTypmodError;

    fn try_from(raw: RawNumericTypmod) -> Result<Self, Self::Error> {
        Self::new(raw.precision, raw.scale)
    }
}

impl fmt::Display for NumericTypmod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "numeric({},{})", self.precision, self.scale)
    }
}

/// Exact canonical finite decimal value within `PostgreSQL`'s `numeric` range.
///
/// Value equals `(-1)^negative * 0.<digits> * 10^exponent`, with no leading or trailing `'0'` in
/// `digits`. Zero is represented uniquely as `negative = false`, `digits = ""`, `exponent = 0`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decimal {
    negative: bool,
    digits: String,
    exponent: i32,
}

impl Decimal {
    #[must_use]
    pub const fn zero() -> Self {
        Self { negative: false, digits: String::new(), exponent: 0 }
    }

    #[must_use]
    pub fn from_i64(value: i64) -> Self {
        Self::from_i128(i128::from(value))
    }

    #[must_use]
    pub fn from_i128(value: i128) -> Self {
        if value == 0 {
            return Self::zero();
        }
        let negative = value.is_negative();
        let raw = value.unsigned_abs().to_string();
        let trimmed = raw.trim_end_matches('0');
        let Ok(exponent) = i32::try_from(raw.len()) else {
            return Self::zero();
        };
        Self { negative, digits: trimmed.to_owned(), exponent }
    }

    /// Constructs a canonical decimal from unnormalized digits representing
    /// `(-1)^negative * 0.<digits> * 10^exponent`.
    ///
    /// # Errors
    /// Returns [`NumericParseError::InvalidSyntax`] if `digits` contains a non-ASCII-digit, or
    /// [`NumericParseError::Overflow`] if the normalized value exceeds `PostgreSQL`'s `numeric`
    /// digit limits.
    pub fn from_parts(
        negative: bool,
        digits: &str,
        exponent: i64,
    ) -> Result<Self, NumericParseError> {
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(NumericParseError::InvalidSyntax);
        }
        let no_leading = digits.trim_start_matches('0');
        let trimmed = no_leading.trim_end_matches('0');
        if trimmed.is_empty() {
            return Ok(Self::zero());
        }
        let leading_zeros = i64::try_from(digits.len() - no_leading.len())
            .map_err(|_| NumericParseError::Overflow)?;
        let normalized_exp =
            exponent.checked_sub(leading_zeros).ok_or(NumericParseError::Overflow)?;
        let int_digits = normalized_exp.max(0);
        let len_i64 = i64::try_from(trimmed.len()).map_err(|_| NumericParseError::Overflow)?;
        let frac_digits =
            len_i64.checked_sub(normalized_exp).ok_or(NumericParseError::Overflow)?.max(0);
        if int_digits > i64::from(MAX_INTEGER_DIGITS)
            || frac_digits > i64::from(MAX_FRACTIONAL_DIGITS)
        {
            return Err(NumericParseError::Overflow);
        }
        let exp = i32::try_from(normalized_exp).map_err(|_| NumericParseError::Overflow)?;
        Ok(Self { negative, digits: trimmed.to_owned(), exponent: exp })
    }

    /// Parses a plain decimal string (optional leading `-`, digits, optional `.` and digits; no
    /// whitespace, underscores, or exponent) into canonical form.
    ///
    /// # Errors
    /// Returns [`NumericParseError`] on invalid syntax or overflow.
    pub fn from_plain_str(text: &str) -> Result<Self, NumericParseError> {
        let (negative, rest) = match text.strip_prefix('-') {
            Some(tail) => (true, tail),
            None => (false, text),
        };
        let (int_part, frac_part) = match rest.split_once('.') {
            Some((i, f)) if !f.contains('.') => (i, f),
            Some(_) => return Err(NumericParseError::InvalidSyntax),
            None => (rest, ""),
        };
        if int_part.is_empty() && frac_part.is_empty() {
            return Err(NumericParseError::InvalidSyntax);
        }
        let mut combined = String::with_capacity(int_part.len() + frac_part.len());
        combined.push_str(int_part);
        combined.push_str(frac_part);
        let exponent = i64::try_from(int_part.len()).map_err(|_| NumericParseError::Overflow)?;
        Self::from_parts(negative, &combined, exponent)
    }

    #[must_use]
    pub const fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    #[must_use]
    pub const fn is_negative(&self) -> bool {
        self.negative
    }

    #[must_use]
    pub fn digits(&self) -> &str {
        &self.digits
    }

    #[must_use]
    pub const fn exponent(&self) -> i32 {
        self.exponent
    }

    #[must_use]
    pub fn integer_digits(&self) -> u32 {
        u32::try_from(self.exponent.max(0)).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn fractional_digits(&self) -> u32 {
        if self.is_zero() {
            return 0;
        }
        let len = i64::try_from(self.digits.len()).unwrap_or(i64::MAX);
        let frac = len.saturating_sub(i64::from(self.exponent)).max(0);
        u32::try_from(frac).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn negate(&self) -> Self {
        if self.is_zero() {
            return Self::zero();
        }
        Self { negative: !self.negative, digits: self.digits.clone(), exponent: self.exponent }
    }

    /// Rounds half away from zero to `scale` fractional digits (`PostgreSQL` `numeric` rounding).
    ///
    /// # Errors
    /// Returns [`NumericParseError::Overflow`] if rounding carries past [`MAX_INTEGER_DIGITS`].
    pub fn round_to_scale(&self, scale: i16) -> Result<Self, NumericParseError> {
        if self.is_zero() {
            return Ok(Self::zero());
        }
        let keep = i64::from(self.exponent) + i64::from(scale);
        if keep < 0 {
            return Ok(Self::zero());
        }
        if keep == 0 {
            return if self.digits.bytes().next().is_some_and(|b| b >= b'5') {
                Self::from_parts(self.negative, "1", 1 - i64::from(scale))
            } else {
                Ok(Self::zero())
            };
        }
        let Ok(keep_len) = usize::try_from(keep) else {
            return Ok(self.clone());
        };
        let Some((prefix, rest)) = self.digits.split_at_checked(keep_len) else {
            return Ok(self.clone());
        };
        if rest.bytes().next().is_none_or(|b| b < b'5') {
            return Self::from_parts(self.negative, prefix, i64::from(self.exponent));
        }
        let (incremented, carried_out) = increment_digits(prefix);
        let new_exp = i64::from(self.exponent) + i64::from(carried_out);
        Self::from_parts(self.negative, &incremented, new_exp)
    }

    /// Returns whether an already-rounded value satisfies `|self| < 10^(p - s)`.
    #[must_use]
    pub fn fits_typmod(&self, typmod: NumericTypmod) -> bool {
        self.is_zero() || self.exponent <= typmod.max_integer_digits()
    }

    /// Rounds to `typmod.scale()` and enforces `|rounded| < 10^(p - s)`.
    ///
    /// # Errors
    /// Returns [`NumericFieldOverflow::Magnitude`] if the rounded value overflows `typmod`.
    pub fn apply_typmod(&self, typmod: NumericTypmod) -> Result<Self, NumericFieldOverflow> {
        let rounded = self
            .round_to_scale(typmod.scale())
            .map_err(|_| NumericFieldOverflow::Magnitude(typmod))?;
        if rounded.fits_typmod(typmod) {
            Ok(rounded)
        } else {
            Err(NumericFieldOverflow::Magnitude(typmod))
        }
    }

    /// Exact `(signed_numerator, power_of_10_denominator)` strings suitable for rational solvers.
    #[must_use]
    pub fn to_rational_parts(&self) -> (String, String) {
        if self.is_zero() {
            return (String::from("0"), String::from("1"));
        }
        let len = i64::try_from(self.digits.len()).unwrap_or(i64::MAX);
        let exp = i64::from(self.exponent);
        let sign = if self.negative { "-" } else { "" };
        if exp >= len {
            let zeros = usize::try_from(exp - len).unwrap_or(0);
            let mut num = String::with_capacity(sign.len() + self.digits.len() + zeros);
            num.push_str(sign);
            num.push_str(&self.digits);
            push_zeros(&mut num, zeros);
            return (num, String::from("1"));
        }
        let scale = usize::try_from(len - exp).unwrap_or(0);
        let mut num = String::with_capacity(sign.len() + self.digits.len());
        num.push_str(sign);
        num.push_str(&self.digits);
        let mut den = String::with_capacity(1 + scale);
        den.push('1');
        push_zeros(&mut den, scale);
        (num, den)
    }

    #[must_use]
    pub fn to_i128_if_integer(&self) -> Option<i128> {
        if self.is_zero() {
            return Some(0);
        }
        if self.fractional_digits() > 0 || self.exponent > 39 {
            return None;
        }
        self.to_string().parse::<i128>().ok()
    }
}

impl Neg for Decimal {
    type Output = Self;

    fn neg(self) -> Self::Output {
        self.negate()
    }
}

impl Neg for &Decimal {
    type Output = Decimal;

    fn neg(self) -> Self::Output {
        self.negate()
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.negative, other.negative) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => cmp_magnitude(self, other),
            (true, true) => cmp_magnitude(other, self),
        }
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_zero() {
            return f.write_str("0");
        }
        if self.negative {
            f.write_str("-")?;
        }
        if self.exponent <= 0 {
            f.write_str("0.")?;
            let leading_zeros =
                usize::try_from(i64::from(self.exponent).unsigned_abs()).unwrap_or(usize::MAX);
            write_zeros(f, leading_zeros)?;
            return f.write_str(&self.digits);
        }
        let exp_len = usize::try_from(self.exponent).unwrap_or(usize::MAX);
        if let Some((int_part, frac_part)) = self.digits.split_at_checked(exp_len) {
            f.write_str(int_part)?;
            if !frac_part.is_empty() {
                f.write_str(".")?;
                f.write_str(frac_part)?;
            }
            return Ok(());
        }
        f.write_str(&self.digits)?;
        write_zeros(f, exp_len - self.digits.len())
    }
}

impl Serialize for Decimal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Decimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let expected = "a canonical decimal string";
        match Self::from_plain_str(&text) {
            Ok(parsed) if parsed.to_string() == text => Ok(parsed),
            _ => Err(D::Error::invalid_value(Unexpected::Str(&text), &expected)),
        }
    }
}

// PostgreSQL numeric ordering places -Infinity < finite values < Infinity < NaN, with NaN = NaN.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Numeric {
    NegInfinity,
    Finite(Decimal),
    Infinity,
    NaN,
}

impl Numeric {
    #[must_use]
    pub const fn zero() -> Self {
        Self::Finite(Decimal::zero())
    }

    #[must_use]
    pub fn from_i64(value: i64) -> Self {
        Self::Finite(Decimal::from_i64(value))
    }

    #[must_use]
    pub fn from_i128(value: i128) -> Self {
        Self::Finite(Decimal::from_i128(value))
    }

    #[must_use]
    pub fn negate(&self) -> Self {
        match self {
            Self::NegInfinity => Self::Infinity,
            Self::Finite(decimal) => Self::Finite(decimal.negate()),
            Self::Infinity => Self::NegInfinity,
            Self::NaN => Self::NaN,
        }
    }

    /// Rounds finite values to `typmod.scale()` and enforces `typmod`'s range.
    ///
    /// # Errors
    /// Returns [`NumericFieldOverflow`] for infinities or finite values that overflow `typmod`.
    pub fn apply_typmod(&self, typmod: NumericTypmod) -> Result<Self, NumericFieldOverflow> {
        match self {
            // PostgreSQL allows NaN in any numeric(p, s) column, while rejecting infinities.
            Self::NaN => Ok(Self::NaN),
            Self::Infinity | Self::NegInfinity => Err(NumericFieldOverflow::Infinite(typmod)),
            Self::Finite(decimal) => decimal.apply_typmod(typmod).map(Self::Finite),
        }
    }

    /// Parses canonical `PostgreSQL` `numeric` output text (`"12.5"`, `"NaN"`, `"Infinity"`,
    /// `"-Infinity"`).
    ///
    /// # Errors
    /// Returns [`NumericParseError`] if the text is not valid plain numeric output.
    pub fn parse_output(text: &str) -> Result<Self, NumericParseError> {
        match text {
            "-Infinity" => Ok(Self::NegInfinity),
            "Infinity" => Ok(Self::Infinity),
            "NaN" => Ok(Self::NaN),
            _ => Decimal::from_plain_str(text).map(Self::Finite),
        }
    }
}

impl Neg for Numeric {
    type Output = Self;

    fn neg(self) -> Self::Output {
        self.negate()
    }
}

impl Neg for &Numeric {
    type Output = Numeric;

    fn neg(self) -> Self::Output {
        self.negate()
    }
}

impl fmt::Display for Numeric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NegInfinity => f.write_str("-Infinity"),
            Self::Finite(decimal) => fmt::Display::fmt(decimal, f),
            Self::Infinity => f.write_str("Infinity"),
            Self::NaN => f.write_str("NaN"),
        }
    }
}

impl Serialize for Numeric {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Numeric {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let expected = "a numeric value in canonical PostgreSQL output format";
        match Self::parse_output(&text) {
            Ok(parsed) if parsed.to_string() == text => Ok(parsed),
            _ => Err(D::Error::invalid_value(Unexpected::Str(&text), &expected)),
        }
    }
}

fn cmp_magnitude(left: &Decimal, right: &Decimal) -> Ordering {
    match (left.is_zero(), right.is_zero()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => {
            left.exponent.cmp(&right.exponent).then_with(|| left.digits.cmp(&right.digits))
        }
    }
}

fn increment_digits(digits: &str) -> (String, bool) {
    let mut reversed = Vec::with_capacity(digits.len());
    let mut carry = true;
    for byte in digits.bytes().rev() {
        if carry {
            if byte == b'9' {
                reversed.push(b'0');
            } else {
                reversed.push(byte + 1);
                carry = false;
            }
        } else {
            reversed.push(byte);
        }
    }
    if carry {
        return (String::from("1"), true);
    }
    reversed.reverse();
    let out = String::from_utf8(reversed).unwrap_or_default();
    (out, false)
}

fn push_zeros(out: &mut String, count: usize) {
    out.extend(std::iter::repeat_n('0', count));
}

fn write_zeros(f: &mut fmt::Formatter<'_>, count: usize) -> fmt::Result {
    for _ in 0..count {
        f.write_str("0")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde::de::IntoDeserializer;
    use serde::de::value::{Error, I32Deserializer, StrDeserializer};

    use super::{
        Decimal, MAX_FRACTIONAL_DIGITS, MAX_INTEGER_DIGITS, Numeric, NumericFieldOverflow,
        NumericParseError, NumericTypmod, NumericTypmodError,
    };

    fn dec(text: &str) -> Decimal {
        Decimal::from_plain_str(text).expect("valid decimal")
    }

    fn typmod(p: u16, s: i16) -> NumericTypmod {
        NumericTypmod::new(p, s).expect("valid typmod")
    }

    #[test]
    fn typmod_validates_postgres_bounds() {
        assert_eq!(typmod(1, -1000).precision(), 1);
        assert_eq!(typmod(1, -1000).scale(), -1000);
        assert_eq!(typmod(1000, 1000).max_integer_digits(), 0);
        assert_eq!(typmod(3, 5).max_integer_digits(), -2);
        assert_eq!(typmod(2, -3).max_integer_digits(), 5);
        assert_eq!(typmod(10, 2).to_string(), "numeric(10,2)");

        assert_eq!(NumericTypmod::new(0, 0), Err(NumericTypmodError::PrecisionOutOfRange(0)));
        assert_eq!(NumericTypmod::new(1001, 0), Err(NumericTypmodError::PrecisionOutOfRange(1001)));
        assert_eq!(NumericTypmod::new(5, -1001), Err(NumericTypmodError::ScaleOutOfRange(-1001)));
        assert_eq!(NumericTypmod::new(5, 1001), Err(NumericTypmodError::ScaleOutOfRange(1001)));
    }

    #[test]
    fn decimal_canonicalizes_and_formats() {
        assert_eq!(dec("0"), Decimal::zero());
        assert_eq!(dec("-0"), Decimal::zero());
        assert_eq!(dec("-0.000"), Decimal::zero());
        assert_eq!(dec("001.00"), dec("1"));
        assert_eq!(dec("1.0"), dec("1.00"));
        assert_eq!(dec("0.00120").to_string(), "0.0012");
        assert_eq!(dec("-0.00120").to_string(), "-0.0012");
        assert_eq!(dec("1000.00").to_string(), "1000");
        assert_eq!(dec("12.50").to_string(), "12.5");
        assert_eq!(dec("-12.50").to_string(), "-12.5");
        assert_eq!(Decimal::from_i64(i64::MIN).to_string(), "-9223372036854775808");
        assert_eq!(Decimal::from_i128(i128::MIN).to_i128_if_integer(), Some(i128::MIN));
        assert_eq!(Decimal::from_i128(i128::MAX).to_i128_if_integer(), Some(i128::MAX));
        assert_eq!(dec("1.5").to_i128_if_integer(), None);
    }

    #[test]
    fn numeric_ordering_matches_postgres() {
        let ordered = [
            Numeric::NegInfinity,
            Numeric::Finite(dec("-100")),
            Numeric::Finite(dec("-12.51")),
            Numeric::Finite(dec("-12.5")),
            Numeric::Finite(dec("-1")),
            Numeric::Finite(dec("-0.01")),
            Numeric::Finite(dec("-0.009")),
            Numeric::zero(),
            Numeric::Finite(dec("0.009")),
            Numeric::Finite(dec("0.01")),
            Numeric::Finite(dec("1")),
            Numeric::Finite(dec("12.5")),
            Numeric::Finite(dec("12.51")),
            Numeric::Finite(dec("100")),
            Numeric::Infinity,
            Numeric::NaN,
        ];
        for pair in ordered.windows(2) {
            assert!(pair[0] < pair[1], "expected {} < {}", pair[0], pair[1]);
        }
        assert_eq!(Numeric::NaN, Numeric::NaN);
        assert_eq!(Numeric::Finite(dec("1.0")), Numeric::Finite(dec("1.00")));
    }

    #[test]
    fn rounding_matches_postgres_16() {
        let cases = [
            ("1.005", 2, "1.01"),
            ("-1.005", 2, "-1.01"),
            ("9.995", 2, "10"),
            ("1.995", 2, "2"),
            ("0.005", 2, "0.01"),
            ("-0.005", 2, "-0.01"),
            ("0.004", 2, "0"),
            ("0.0009", 2, "0"),
            ("12345", -3, "12000"),
            ("12500", -3, "13000"),
            ("500", -3, "1000"),
        ];
        for (input, scale, expected) in cases {
            assert_eq!(dec(input).round_to_scale(scale), Ok(dec(expected)), "{input} at {scale}");
        }
    }

    #[test]
    fn typmod_enforcement_matches_postgres_16() {
        use NumericFieldOverflow::{Infinite, Magnitude};
        let finite = |text| Numeric::Finite(dec(text));
        let cases = [
            (finite("99.99"), typmod(4, 2), Ok(finite("99.99"))),
            (finite("100"), typmod(4, 2), Err(Magnitude(typmod(4, 2)))),
            (finite("99.995"), typmod(4, 2), Err(Magnitude(typmod(4, 2)))),
            (finite("0.0012"), typmod(3, 5), Ok(finite("0.0012"))),
            (finite("1.5"), typmod(3, 5), Err(Magnitude(typmod(3, 5)))),
            (finite("12345"), typmod(2, -3), Ok(finite("12000"))),
            (Numeric::NaN, typmod(5, 0), Ok(Numeric::NaN)),
            (Numeric::Infinity, typmod(5, 0), Err(Infinite(typmod(5, 0)))),
            (Numeric::NegInfinity, typmod(5, 2), Err(Infinite(typmod(5, 2)))),
        ];
        for (value, typmod, expected) in cases {
            assert_eq!(value.apply_typmod(typmod), expected, "{value} as {typmod}");
        }
    }

    #[test]
    fn digit_limits_enforce_postgres_bounds() {
        let max_int = "9".repeat(MAX_INTEGER_DIGITS as usize);
        assert!(Decimal::from_plain_str(&max_int).is_ok());
        let over_int = "9".repeat(MAX_INTEGER_DIGITS as usize + 1);
        assert_eq!(Decimal::from_plain_str(&over_int), Err(NumericParseError::Overflow));

        let max_frac = format!("0.{}1", "0".repeat(MAX_FRACTIONAL_DIGITS as usize - 1));
        assert!(Decimal::from_plain_str(&max_frac).is_ok());
        let over_frac = format!("0.{}1", "0".repeat(MAX_FRACTIONAL_DIGITS as usize));
        assert_eq!(Decimal::from_plain_str(&over_frac), Err(NumericParseError::Overflow));
    }

    #[test]
    fn rational_parts_and_negation_are_exact() {
        assert_eq!(Decimal::zero().to_rational_parts(), (String::from("0"), String::from("1")));
        assert_eq!(dec("12.5").to_rational_parts(), (String::from("125"), String::from("10")));
        assert_eq!(
            dec("-0.0012").to_rational_parts(),
            (String::from("-12"), String::from("10000"))
        );
        assert_eq!(dec("1000").to_rational_parts(), (String::from("1000"), String::from("1")));

        assert_eq!(-Numeric::Infinity, Numeric::NegInfinity);
        assert_eq!(-Numeric::NegInfinity, Numeric::Infinity);
        assert_eq!(-Numeric::NaN, Numeric::NaN);
        assert_eq!(-Numeric::zero(), Numeric::zero());
        assert_eq!(-Numeric::Finite(dec("12.5")), Numeric::Finite(dec("-12.5")));
    }

    #[test]
    fn serde_round_trips_canonical_and_rejects_non_canonical() {
        for value in [
            Numeric::NegInfinity,
            Numeric::Finite(dec("-0.0012")),
            Numeric::zero(),
            Numeric::Finite(dec("12.5")),
            Numeric::Finite(dec("1000")),
            Numeric::Infinity,
            Numeric::NaN,
        ] {
            let text = value.to_string();
            let de: StrDeserializer<'_, Error> = text.as_str().into_deserializer();
            assert_eq!(Numeric::deserialize(de), Ok(value));
        }

        for bad in ["1.50", "+1", "-0", "nan", "inf", "infinity", "01", ".5", "1."] {
            let de: StrDeserializer<'_, Error> = bad.into_deserializer();
            assert!(Numeric::deserialize(de).is_err(), "expected rejection for {bad}");
        }
        let int_de: I32Deserializer<Error> = 42.into_deserializer();
        assert!(Numeric::deserialize(int_de).is_err());
    }
}
