use super::{Divisor, rounded_multiple, rounded_quotient};
use crate::test_support::*;

fn decimal(text: &str) -> Decimal {
    Decimal::from_plain_str(text).unwrap()
}

fn assert_rounding(count: u64, places: u32) {
    let (factor, divisor) = (pow10_int(places), Int::from_u64(count));
    for units in 0..=count {
        let n = Int::from_u64(units).to_real();
        let quotient = &n * factor.to_real() / Int::from_u64(count).to_real();
        let expected = (quotient + Real::from_rational(1, 2)).to_int().to_real();
        assert!(simplifies_equal(&rounded_multiple(&n, &factor, &divisor), &expected));
        assert!(simplifies_equal(&rounded_multiple(&(-n), &factor, &divisor), &-expected));
    }
}

#[test]
fn multiples_round_half_away_from_zero_for_every_remainder() {
    for count in [1, 2, 3, 4, 5, 6, 7, 11] {
        for places in [0, 1, 2, 20] {
            assert_rounding(count, places);
        }
    }
}

#[test]
fn constant_divisors_round_like_postgresql_for_every_sign_scale_and_magnitude() {
    for (total, divisor, scale, expected) in [
        ("7", "-2", 0, "-3.5"),
        ("-7", "-3", 0, "2.3333333333333333"),
        ("9", "-1", 0, "-9"),
        ("0", "-3", 2, "0"),
        ("0.09", "-0.1", 2, "-0.9"),
        ("1", "3", 2, "0.33333333333333333333"),
        ("19.99", "7", 2, "2.8557142857142857"),
        ("19.99", "-7.5", 2, "-2.6653333333333333"),
        ("-5", "0.07", 2, "-71.4285714285714286"),
        ("1", "0.3", 1, "3.3333333333333333"),
        ("10", "2.5", 2, "4"),
        ("1", "0.0001", 4, "10000"),
        ("1", "0.00003", 5, "33333.333333333333"),
        ("3", "0.00000009", 8, "33333333.333333333333"),
        ("0.0009", "0.0011", 4, "0.81818181818181818182"),
        ("0.0011", "0.0009", 4, "1.2222222222222222"),
        ("123456789012345678", "0.007", 3, "17636684144620811142.857"),
        ("1", "9999", 0, "0.00010001000100010001"),
        ("1", "10001", 0, "0.000099990000999900009999"),
        ("2", "10001", 0, "0.00019998000199980002"),
        ("99999999.99", "99999999", 2, "1.000000009900000099"),
        ("12345.67", "100000000000000000001", 2, "0.000000000000000123456699999999999999"),
        ("0.01", "99999999999999999999999", 2, "0.0000000000000000000000001"),
        ("1.00000000000000000001", "2", 20, "0.50000000000000000001"),
        ("1.00000000000000000001", "-2", 20, "-0.50000000000000000001"),
        ("-1.00000000000000000001", "0.4", 20, "-2.50000000000000000003"),
    ] {
        let (total, constant) = (numeric_sym(total).finite, decimal(divisor));
        let actual = rounded_quotient(&total, &constant, scale, None).unwrap();
        let equal = simplifies_equal(&actual, &numeric_sym(expected).finite);
        assert!(equal, "{total} / {divisor} at scale {scale}");
    }
    let tiny = |digit| format!("0.{}{digit}", "0".repeat(998));
    let actual = rounded_quotient(&numeric_sym(&tiny("1")).finite, &decimal("3"), 1000, None);
    assert!(simplifies_equal(&actual.unwrap(), &numeric_sym(&tiny("03")).finite));
    assert!(rounded_quotient(&numeric_sym("1").finite, &Decimal::zero(), 0, None).is_err());
}

#[test]
fn quotient_weights_change_after_the_leading_divisor_digit() {
    for (divisor, threshold) in [
        ("1", "2"),
        ("9999", "10000"),
        ("10000", "20000"),
        ("10001", "20000"),
        ("19999", "20000"),
        ("20000", "30000"),
        ("100000000", "200000000"),
        ("0.5", "0.5001"),
        ("-2.75", "3"),
        ("0.00003", "0.00003001"),
    ] {
        let cutoff = Divisor::new(&decimal(divisor)).unwrap().cutoff;
        assert!(simplifies_equal(&cutoff, &numeric_sym(threshold).finite), "{divisor}");
    }
}
