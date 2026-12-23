use super::{Average, GroupView, Source, divide, leading_cutoff, pow10_int, rounded_multiple};
use crate::test_support::*;

fn simplifies_equal(actual: &Real, expected: &Real) -> bool {
    actual.eq(expected).simplify().as_bool() == Some(true)
}

fn assert_mean(source: Source, rows: &[SymRow], members: &[bool], expected: Option<&str>) {
    let average = Average { column: 0, source };
    let ty = if let Source::Integer = source { SqlType::Int } else { SqlType::Numeric };
    let schema = [col_meta(None, "v", ty)];
    let members = members.iter().map(|&member| Bool::from_bool(member)).collect();
    let mean = average.mean(&GroupView::new(&schema, rows, members)).unwrap();
    assert_same_val(&SymVal::Numeric(mean), &numeric_val(expected));
}

fn assert_rounding(count: u64, places: u32) {
    let factor = pow10_int(places);
    for units in 0..=count {
        let n = Int::from_u64(units).to_real();
        let quotient = &n * factor.to_real() / Int::from_u64(count).to_real();
        let expected = (quotient + Real::from_rational(1, 2)).to_int().to_real();
        assert!(simplifies_equal(&rounded_multiple(&n, &factor, count), &expected));
        assert!(simplifies_equal(&rounded_multiple(&(-n), &factor, count), &-expected));
    }
}

#[test]
fn an_average_forgets_the_scale_of_its_inputs() {
    let rows = ["1", "2"].map(|value| sym_row(true, vec![numeric_val(Some(value))]));
    let schema = [col_meta(None, "v", SqlType::Numeric)];
    let source = Source::Decimal(NumericTypmod::new(5, 0).unwrap());
    let members = vec![Bool::from_bool(true); 2];
    let mean = Average { column: 0, source }.mean(&GroupView::new(&schema, &rows, members));
    let rounded = mean.unwrap().val.round_to_typmod(NumericTypmod::new(5, 0).unwrap());
    assert_numeric_eq(&rounded, "2");
}

#[test]
fn average_division_rounding_and_count_cutoffs_match_postgresql() {
    for (sum, count, scale, expected) in [
        ("1", 3, 0, "0.33333333333333333333"),
        ("4", 3, 0, "1.3333333333333333"),
        ("3.99", 3, 2, "1.33"),
        ("4.01", 3, 2, "1.3366666666666667"),
        ("40001", 3, 0, "13333.666666666667"),
        ("0.00001", 3, 5, "0.000003333333333333333333"),
        ("1", 3, 24, "0.333333333333333333333333"),
        ("-1000", 3, 0, "-333.3333333333333333"),
        ("200000000000000001", 2, 0, "100000000000000001"),
        ("-200000000000000001", 2, 0, "-100000000000000001"),
        ("200000000000000001", 2, 2, "100000000000000000.5"),
        ("4000000000000", 3, 0, "1333333333333.3333"),
        ("3999999999998", 3, 0, "1333333333332.66666667"),
    ] {
        let typmod = (scale != 0).then(|| NumericTypmod::new(40, scale).unwrap());
        let actual = divide(&numeric_sym(sum).finite, &Int::from_u64(count), 5, typmod);
        let equal = simplifies_equal(&actual, &numeric_sym(expected).finite);
        assert!(equal, "sum {sum}, count {count}, scale {scale}");
    }
    for (precision, scale, sum) in [
        (4, 0, "29997"),
        (6, 2, "-29999.96"),
        (3, 7, "0.0002996"),
        (4, -2, "-2999700"),
        (20, 2, "2999999999999999999.96"),
    ] {
        let total = numeric_sym(sum).finite;
        let count = Int::from_u64(3);
        let narrow = Some(NumericTypmod::new(precision, scale).unwrap());
        let expected = divide(&total, &count, 3, Some(NumericTypmod::new(1000, scale).unwrap()));
        assert!(simplifies_equal(&divide(&total, &count, 3, narrow), &expected));
    }
    for count in [1, 2, 3, 4, 5, 6, 7, 11] {
        for places in [0, 1, 2, 20] {
            assert_rounding(count, places);
        }
    }
    for (count, threshold) in [
        (1, 2),
        (9999, 10000),
        (10000, 20000),
        (10001, 20000),
        (19999, 20000),
        (20000, 30000),
        (100_000_000, 200_000_000),
    ] {
        let (cutoff, _) = leading_cutoff(count);
        assert!(simplifies_equal(&cutoff, &Int::from_u64(threshold).to_real()));
    }
}

#[test]
fn average_skips_nulls_nonmembers_and_null_keys_and_rounds_to_the_declared_scale() {
    let rows = [Some(1), None, Some(2), Some(8)].map(|n| sym_row(true, vec![int_val(n)]));
    assert_mean(Source::Integer, &rows, &[true, true, true, false], Some("1.5"));
    assert_mean(Source::Integer, &rows, &[false, true, false, false], None);
    let rows = [None, Some("5")].map(|n| sym_row(true, vec![numeric_val(n)]));
    assert_mean(Source::GroupingKey, &rows, &[true, false], None);
    let decimal = |digits, scale| Source::Decimal(NumericTypmod::new(digits, scale).unwrap());
    let rows = ["-1000", "0", "0"].map(|n| sym_row(true, vec![numeric_val(Some(n))]));
    assert_mean(decimal(2, -3), &rows, &[true; 3], Some("-333.3333333333333333"));
    let cents = decimal(22, 2);
    let rows = [Some("100000000000000000.00"), Some("100000000000000000.01"), None, Some("NaN")]
        .map(|v| sym_row(true, vec![numeric_val(v)]));
    for (mask, expected) in [
        ([true, true, true, false], Some("100000000000000000.01")),
        ([true, false, true, false], Some("100000000000000000")),
        ([true, true, true, true], Some("NaN")),
        ([false, false, true, false], None),
    ] {
        assert_mean(cents, &rows, &mask, expected);
    }
}
