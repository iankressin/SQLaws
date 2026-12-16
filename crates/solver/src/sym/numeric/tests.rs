use z3::ast::{Bool, Int};

use crate::sym::SymInt;
use crate::test_support::{
    assert_invariant_err, assert_numeric_eq, eval_z3_bool, int_val, numeric_sym, numeric_val,
    sym_row,
};

use super::{NumericKind, SymNumeric, promote_int_to_numeric, sum_numerics};

#[test]
fn kind_codes_follow_postgresql_category_order_and_reject_unknown_codes() {
    let kinds =
        [NumericKind::NegInfinity, NumericKind::Finite, NumericKind::Infinity, NumericKind::NaN];
    for (code, kind) in (0..).zip(kinds) {
        assert_eq!(kind.code(), code);
        assert_eq!(NumericKind::from_code(i128::from(code)), Some(kind));
    }
    for code in [-1, 4, i128::MAX] {
        assert_eq!(NumericKind::from_code(code), None);
    }
    let values = ["-Infinity", "5", "Infinity", "NaN"].map(numeric_sym);
    for pair in values.windows(2) {
        assert!(eval_z3_bool(&pair[0].kind.lt(&pair[1].kind)));
    }
}

#[test]
fn literals_and_promoted_ints_encode_exact_values_and_keep_nullness() {
    let huge = format!("-{}.{}", "9".repeat(60), "1".repeat(40));
    for text in ["-Infinity", "0", "12.5", "-0.001", "7", "Infinity", "NaN", huge.as_str()] {
        assert_numeric_eq(&numeric_sym(text), text);
    }
    assert_numeric_eq(&numeric_sym("1.00"), "1");
    let promoted = promote_int_to_numeric(&SymInt::non_null(Int::from_i64(-42)));
    assert!(!eval_z3_bool(&promoted.is_null));
    assert_numeric_eq(&promoted.val, "-42");
    assert!(eval_z3_bool(&promote_int_to_numeric(&SymInt::null()).is_null));
    assert!(eval_z3_bool(&SymNumeric::null().is_null));
}

#[test]
fn equality_negation_addition_and_subtraction_follow_postgresql_special_value_rules() {
    for (left, right, expected) in [
        ("NaN", "NaN", true),
        ("Infinity", "Infinity", true),
        ("-Infinity", "-Infinity", true),
        ("1.0", "1.00", true),
        ("0", "NaN", false),
        ("0", "Infinity", false),
        ("Infinity", "-Infinity", false),
        ("NaN", "Infinity", false),
        ("2.5", "-2.5", false),
    ] {
        let equal = numeric_sym(left).equals(&numeric_sym(right));
        assert_eq!(eval_z3_bool(&equal), expected, "{left} = {right}");
    }
    for (input, expected) in [
        ("-Infinity", "Infinity"),
        ("Infinity", "-Infinity"),
        ("NaN", "NaN"),
        ("0", "0"),
        ("12.5", "-12.5"),
        ("-0.001", "0.001"),
    ] {
        assert_numeric_eq(&numeric_sym(input).negate(), expected);
    }
    for (left, right, sum) in [
        ("1.5", "2.25", "3.75"),
        ("Infinity", "1.5", "Infinity"),
        ("-Infinity", "-Infinity", "-Infinity"),
        ("Infinity", "-Infinity", "NaN"),
        ("-Infinity", "Infinity", "NaN"),
        ("NaN", "Infinity", "NaN"),
        ("-Infinity", "NaN", "NaN"),
        ("NaN", "0", "NaN"),
    ] {
        assert_numeric_eq(&numeric_sym(left).add(&numeric_sym(right)), sum);
    }
    for (left, right, difference) in [
        ("5", "7.5", "-2.5"),
        ("1.0", "1", "0"),
        ("Infinity", "Infinity", "NaN"),
        ("Infinity", "-Infinity", "Infinity"),
        ("-Infinity", "Infinity", "-Infinity"),
        ("Infinity", "1", "Infinity"),
        ("1", "Infinity", "-Infinity"),
        ("1", "NaN", "NaN"),
    ] {
        assert_numeric_eq(&numeric_sym(left).sub(&numeric_sym(right)), difference);
    }
}

type SumRow<'a> = (bool, Option<&'a str>);

const SUMS: [(&[SumRow<'_>], Option<&str>); 8] = [
    (&[], None),
    (&[(true, None), (false, Some("5"))], None),
    (&[(true, Some("1.5")), (true, None), (true, Some("1.5")), (false, Some("9"))], Some("3")),
    (&[(true, Some("Infinity")), (true, None), (true, Some("2.5"))], Some("Infinity")),
    (&[(true, Some("-Infinity")), (true, Some("3"))], Some("-Infinity")),
    (&[(true, Some("Infinity")), (true, Some("-Infinity"))], Some("NaN")),
    (&[(true, Some("NaN")), (true, Some("Infinity"))], Some("NaN")),
    (&[(true, Some("1")), (false, Some("NaN"))], Some("1")),
];

#[test]
fn sum_ignores_nulls_and_absent_rows_follows_postgresql_and_rejects_non_numeric_cells() {
    for (rows, expected) in SUMS {
        let rows: Vec<_> =
            rows.iter().map(|&(present, text)| sym_row(present, vec![numeric_val(text)])).collect();
        let counted: Vec<_> = rows
            .iter()
            .map(|row| Bool::and(&[&row.present, &row.vals[0].is_null().not()]))
            .collect();
        let total = sum_numerics(rows.iter().map(|row| &row.vals[0]).zip(&counted)).expect("sums");
        assert_eq!(eval_z3_bool(&total.is_null), expected.is_none(), "{rows:?}");
        assert_numeric_eq(&total.val, expected.unwrap_or("0"));
    }
    let rows = [sym_row(true, vec![int_val(Some(1))])];
    assert_invariant_err(&sum_numerics(rows.iter().map(|row| (&row.vals[0], &row.present))));
}
