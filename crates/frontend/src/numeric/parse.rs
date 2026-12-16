use sqlws_ir::numeric::MAX_FRACTIONAL_DIGITS;
use sqlws_ir::{Decimal, Numeric, NumericParseError};

use super::cursor::Cursor;
use super::radix::{self, Radix};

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
    match radix_prefix(unsigned) {
        Some((radix, digits)) => radix::parse_integer(negative, radix, digits),
        None => parse_decimal(negative, unsigned),
    }
}

fn radix_prefix(unsigned: &[u8]) -> Option<(Radix, &[u8])> {
    let [b'0', marker, digits @ ..] = unsigned else { return None };
    let radix = match marker.to_ascii_lowercase() {
        b'x' => Radix::Hexadecimal,
        b'o' => Radix::Octal,
        b'b' => Radix::Binary,
        _ => return None,
    };
    Some((radix, digits))
}

fn parse_decimal(negative: bool, unsigned: &[u8]) -> Result<Decimal, NumericParseError> {
    let mut cursor = Cursor::new(unsigned);
    let mantissa = scan_mantissa(&mut cursor)?;
    let exponent =
        if cursor.eat(b'e') || cursor.eat(b'E') { scan_exponent(&mut cursor)? } else { 0 };
    if !cursor.is_empty() {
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

fn scan_mantissa(cursor: &mut Cursor<'_>) -> Result<Mantissa, NumericParseError> {
    let mut after_point = cursor.eat(b'.');
    if !cursor.peek_is(u8::is_ascii_digit) {
        return Err(NumericParseError::InvalidSyntax);
    }
    let mut mantissa = Mantissa::default();
    while let Some(byte) = cursor.peek() {
        match byte {
            b'0'..=b'9' => {
                mantissa.push(byte, after_point);
                cursor.bump();
            }
            b'.' if !after_point => {
                after_point = true;
                cursor.bump();
                // PostgreSQL rejects an underscore directly after the decimal point.
                if cursor.peek() == Some(b'_') {
                    return Err(NumericParseError::InvalidSyntax);
                }
            }
            b'_' => cursor.skip_underscore(u8::is_ascii_digit)?,
            _ => break,
        }
    }
    Ok(mantissa)
}

fn scan_exponent(cursor: &mut Cursor<'_>) -> Result<i64, NumericParseError> {
    let negative = !cursor.eat(b'+') && cursor.eat(b'-');
    if !cursor.peek_is(u8::is_ascii_digit) {
        return Err(NumericParseError::InvalidSyntax);
    }
    let mut exponent: i64 = 0;
    while let Some(byte) = cursor.peek() {
        match byte {
            b'0'..=b'9' => {
                exponent = exponent * 10 + i64::from(byte - b'0');
                if exponent > MAX_EXPONENT {
                    return Err(NumericParseError::Overflow);
                }
                cursor.bump();
            }
            b'_' => cursor.skip_underscore(u8::is_ascii_digit)?,
            _ => break,
        }
    }
    Ok(if negative { -exponent } else { exponent })
}
