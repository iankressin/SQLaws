use std::iter::{Copied, Peekable};
use std::slice::Iter;

use sqlws_ir::numeric::MAX_FRACTIONAL_DIGITS;
use sqlws_ir::{Decimal, Numeric, NumericParseError};

use super::radix::{self, Radix};

/// The input bytes not read yet.
pub(super) type Bytes<'a> = Peekable<Copied<Iter<'a, u8>>>;

// PostgreSQL stops scanning an exponent with "value overflows numeric format" once it exceeds
// PG_INT32_MAX / 2, before it looks at any trailing input.
const MAX_EXPONENT: i64 = 1_073_741_823;

#[derive(Debug, Default)]
struct Mantissa {
    digits: String,
    integer_len: i64,
    fraction_len: i64,
}

impl Mantissa {
    fn push(&mut self, digit: u8, after_point: bool) {
        self.digits.push(char::from(digit));
        if after_point {
            self.fraction_len += 1;
        } else {
            self.integer_len += 1;
        }
    }
}

/// Mirrors `numeric_in` of `PostgreSQL` 16 without a type modifier.
pub(super) fn numeric_in(input: &str) -> Result<Numeric, NumericParseError> {
    let text = input.trim_matches(is_postgres_space).as_bytes();
    let (negative, unsigned) = split_sign(text);
    match unsigned.first() {
        Some(b'0'..=b'9' | b'.') => parse_finite(negative, unsigned).map(Numeric::Finite),
        Some(_) | None => parse_special(text, negative, unsigned),
    }
}

// PostgreSQL skips the bytes C isspace() accepts around numeric input: space, \t, \n, \v, \f, \r.
const fn is_postgres_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

fn split_sign(text: &[u8]) -> (bool, &[u8]) {
    match text {
        [b'-', tail @ ..] => (true, tail),
        [b'+', tail @ ..] => (false, tail),
        unsigned => (false, unsigned),
    }
}

// PostgreSQL accepts NaN only without a sign, while Infinity and inf take an optional sign.
fn parse_special(
    text: &[u8],
    negative: bool,
    unsigned: &[u8],
) -> Result<Numeric, NumericParseError> {
    if text.eq_ignore_ascii_case(b"nan") {
        return Ok(Numeric::NaN);
    }
    if !unsigned.eq_ignore_ascii_case(b"infinity") && !unsigned.eq_ignore_ascii_case(b"inf") {
        return Err(NumericParseError::InvalidSyntax);
    }
    Ok(if negative { Numeric::NegInfinity } else { Numeric::Infinity })
}

fn parse_finite(negative: bool, unsigned: &[u8]) -> Result<Decimal, NumericParseError> {
    let (radix, digits) = match unsigned {
        [b'0', b'x' | b'X', digits @ ..] => (Radix::Hexadecimal, digits),
        [b'0', b'o' | b'O', digits @ ..] => (Radix::Octal, digits),
        [b'0', b'b' | b'B', digits @ ..] => (Radix::Binary, digits),
        _ => return parse_decimal(negative, unsigned),
    };
    radix::parse_integer(negative, radix, digits)
}

fn parse_decimal(negative: bool, unsigned: &[u8]) -> Result<Decimal, NumericParseError> {
    let mut bytes = unsigned.iter().copied().peekable();
    let mantissa = scan_mantissa(&mut bytes)?;
    let has_exponent = bytes.next_if(|byte| matches!(byte, b'e' | b'E')).is_some();
    let exponent = if has_exponent { scan_exponent(&mut bytes)? } else { 0 };
    if bytes.peek().is_some() {
        return Err(NumericParseError::InvalidSyntax);
    }
    // PostgreSQL's display scale counts every fractional input digit, trailing zeros included,
    // so "1.000…" with 16384 zeros overflows although its value is 1.
    let display_scale = (mantissa.fraction_len - exponent).max(0);
    if display_scale > i64::from(MAX_FRACTIONAL_DIGITS) {
        return Err(NumericParseError::Overflow);
    }
    Decimal::from_parts(negative, &mantissa.digits, mantissa.integer_len + exponent)
}

fn scan_mantissa(bytes: &mut Bytes<'_>) -> Result<Mantissa, NumericParseError> {
    let mut after_point = bytes.next_if_eq(&b'.').is_some();
    if !bytes.peek().is_some_and(u8::is_ascii_digit) {
        return Err(NumericParseError::InvalidSyntax);
    }
    let mut mantissa = Mantissa::default();
    while let Some(&byte) = bytes.peek() {
        match byte {
            b'0'..=b'9' => {
                mantissa.push(byte, after_point);
                bytes.next();
            }
            b'.' if !after_point => {
                after_point = true;
                bytes.next();
                // PostgreSQL rejects an underscore directly after the decimal point.
                if bytes.peek() == Some(&b'_') {
                    return Err(NumericParseError::InvalidSyntax);
                }
            }
            b'_' => skip_underscore(bytes, u8::is_ascii_digit)?,
            _ => break,
        }
    }
    Ok(mantissa)
}

fn scan_exponent(bytes: &mut Bytes<'_>) -> Result<i64, NumericParseError> {
    let negative = bytes.next_if_eq(&b'+').is_none() && bytes.next_if_eq(&b'-').is_some();
    if !bytes.peek().is_some_and(u8::is_ascii_digit) {
        return Err(NumericParseError::InvalidSyntax);
    }
    let mut exponent: i64 = 0;
    while let Some(&byte) = bytes.peek() {
        match byte {
            b'0'..=b'9' => {
                exponent = exponent * 10 + i64::from(byte - b'0');
                if exponent > MAX_EXPONENT {
                    return Err(NumericParseError::Overflow);
                }
                bytes.next();
            }
            b'_' => skip_underscore(bytes, u8::is_ascii_digit)?,
            _ => break,
        }
    }
    Ok(if negative { -exponent } else { exponent })
}

/// Consumes the underscore that `bytes` starts with.
pub(super) fn skip_underscore(
    bytes: &mut Bytes<'_>,
    is_digit: impl Fn(&u8) -> bool,
) -> Result<(), NumericParseError> {
    bytes.next();
    // PostgreSQL numeric_in accepts an underscore only when a digit of the same base follows.
    if bytes.peek().is_some_and(is_digit) { Ok(()) } else { Err(NumericParseError::InvalidSyntax) }
}
