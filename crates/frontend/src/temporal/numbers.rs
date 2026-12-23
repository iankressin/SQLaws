use sqlws_ir::temporal::MICROS_PER_SECOND;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) struct IntegerOverflow;

/// Reads an optionally signed decimal prefix the way C's `strtol` does: without any digit the
/// value is 0 and nothing is consumed, so the returned remainder is the whole input.
pub(super) fn long_prefix(text: &str) -> Result<(i64, &str), IntegerOverflow> {
    let (negative, unsigned) = split_sign(text);
    let digit_count = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, rest) = unsigned.split_at_checked(digit_count).unwrap_or(("", unsigned));
    if digits.is_empty() {
        return Ok((0, text));
    }
    let magnitude: i64 = digits.parse().map_err(|_| IntegerOverflow)?;
    let value = if negative { -magnitude } else { magnitude };
    Ok((value, rest))
}

pub(super) fn split_sign(text: &str) -> (bool, &str) {
    if let Some(unsigned) = text.strip_prefix('-') {
        return (true, unsigned);
    }
    (false, text.strip_prefix('+').unwrap_or(text))
}

/// `strtol` narrowed to a C `int`, failing when the value does not fit.
pub(super) fn int_prefix(text: &str) -> Result<(i32, &str), IntegerOverflow> {
    let (value, rest) = long_prefix(text)?;
    let narrowed = i32::try_from(value).map_err(|_| IntegerOverflow)?;
    Ok((narrowed, rest))
}

/// C's `atoi` on leading digits: the value saturates at `i64::MAX` and is then truncated to
/// its low 32 bits, as a C `long` to `int` conversion does.
pub(super) fn wrapping_atoi(digits: &str) -> i64 {
    let saturated = digits.bytes().take_while(u8::is_ascii_digit).fold(0_i64, |total, digit| {
        total.saturating_mul(10).saturating_add(i64::from(digit - b'0'))
    });
    let [b0, b1, b2, b3, ..] = saturated.to_le_bytes();
    i64::from(i32::from_le_bytes([b0, b1, b2, b3]))
}

/// The value of a `.digits` suffix as C's `strtod` reads it; a lone `.` is zero and any other
/// character after the point is rejected.
pub(super) fn fraction_value(point_and_digits: &str) -> Option<f64> {
    let digits = point_and_digits.strip_prefix('.')?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    format!("0.{digits}").parse().ok()
}

/// The double equal to a count from 0 up to 2^32 million.
pub(super) fn exact_double(count: i64) -> Option<f64> {
    const MILLION: i64 = 1_000_000;
    let millions = u32::try_from(count / MILLION).ok()?;
    let rest = u32::try_from(count % MILLION).ok()?;
    Some(f64::from(millions) * 1e6 + f64::from(rest))
}

/// Fractional seconds in microseconds, rounded half to even from the binary double exactly as
/// `PostgreSQL` computes `rint(strtod(fraction) * 1000000)`.
pub(super) fn fraction_micros(point_and_digits: &str) -> Option<i64> {
    let fraction = fraction_value(point_and_digits)?;
    let micros_per_second = f64::from(u32::try_from(MICROS_PER_SECOND).ok()?);
    integral_f64_to_i64((fraction * micros_per_second).round_ties_even())
}

/// The integer a double holds once it has been rounded or truncated to a whole number.
pub(super) fn integral_f64_to_i64(value: f64) -> Option<i64> {
    format!("{value:.0}").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_prefix_follows_strtol() {
        assert_eq!(long_prefix("12:30"), Ok((12, ":30")));
        assert_eq!(long_prefix(":30"), Ok((0, ":30")));
        assert_eq!(long_prefix("-"), Ok((0, "-")));
        assert_eq!(long_prefix("-30x"), Ok((-30, "x")));
        assert_eq!(long_prefix(""), Ok((0, "")));
        assert_eq!(long_prefix("99999999999999999999"), Err(IntegerOverflow));
    }

    #[test]
    fn int_prefix_rejects_values_beyond_c_int() {
        assert_eq!(int_prefix("2147483647"), Ok((i32::MAX, "")));
        assert_eq!(int_prefix("2147483648"), Err(IntegerOverflow));
    }

    #[test]
    fn wrapping_atoi_truncates_like_c() {
        assert_eq!(wrapping_atoi("2026"), 2026);
        assert_eq!(wrapping_atoi("2999999999"), -1_294_967_297);
        assert_eq!(wrapping_atoi("99999999999999999999"), -1);
    }

    #[test]
    fn fraction_micros_matches_double_rounding() {
        assert_eq!(fraction_micros("."), Some(0));
        assert_eq!(fraction_micros(".5"), Some(500_000));
        assert_eq!(fraction_micros(".0000005"), Some(0));
        assert_eq!(fraction_micros(".0000015"), Some(2));
        assert_eq!(fraction_micros(".9999999"), Some(1_000_000));
        assert_eq!(fraction_micros(".5.5"), None);
        assert_eq!(fraction_micros(".5:3"), None);
    }
}
