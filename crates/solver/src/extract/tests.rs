use std::time::{Duration, Instant};

use sqlws_ir::numeric::{MAX_FRACTIONAL_DIGITS, MAX_INTEGER_DIGITS};

use crate::test_support::*;

use super::{
    DecimalReading, SmtReal, eval_decimal, eval_int, parse_smt_int, parse_smt_real,
    read_plain_decimal, terminating_scale,
};

fn decoded_cells() -> [(SymVal, CellValue); 14] {
    let day = civil_date(2026, 11, 1);
    let (noon, infinity) = (civil_timestamp(-4713, 11, 24, 12), Timestamp::INFINITY);
    [
        (opaque_val(Some(9)), opaque_cell("v0")),
        (text_val(Some(9)), text_cell("s0")),
        (opaque_val(Some(-3)), opaque_cell("v1")),
        (opaque_val(None), CellValue::Null),
        (opaque_val(Some(9)), opaque_cell("v0")),
        (text_val(Some(-3)), text_cell("s1")),
        (opaque_val(Some(-3)), opaque_cell("v1")),
        (date_val(Some(day)), CellValue::Date(day)),
        (date_val(Some(Date::NEG_INFINITY)), CellValue::Date(Date::NEG_INFINITY)),
        (date_val(Some(Date::MAX)), CellValue::Date(Date::MAX)),
        (timestamp_val(Some(noon)), CellValue::Timestamp(noon)),
        (timestamp_val(Some(Timestamp::MAX)), CellValue::Timestamp(Timestamp::MAX)),
        (timestamptz_val(Some(infinity)), CellValue::TimestampTz(infinity)),
        (timestamptz_val(None), CellValue::Null),
    ]
}

fn out_of_domain_values() -> [(SymVal, SqlType, i128); 6] {
    let raw_cell = |wrap: fn(SymInt) -> SymVal, ty, raw: i128| {
        (wrap(SymInt::non_null(Int::from_i128(raw))), ty, raw)
    };
    let (date_min, timestamp_min) = (Date::MIN.days(), Timestamp::MIN.micros());
    [
        raw_cell(SymVal::Date, SqlType::Date, i128::from(i32::MAX) - 1),
        raw_cell(SymVal::Date, SqlType::Date, i128::from(i32::MIN) - 1),
        raw_cell(SymVal::Date, SqlType::Date, i128::from(date_min) - 1),
        raw_cell(SymVal::Timestamp, SqlType::Timestamp, i128::from(i64::MAX) - 1),
        raw_cell(SymVal::TimestampTz, SqlType::TimestampTz, i128::from(timestamp_min) - 1),
        raw_cell(SymVal::TimestampTz, SqlType::TimestampTz, i128::from(i64::MAX) + 1),
    ]
}

#[test]
fn opaque_cells_keep_first_seen_labels_across_the_entire_id_range() {
    with_empty_extractor(|extractor| {
        let ids = [42, -7, i128::MAX, i128::MIN, 0, -7, 42, 1];
        let labels = ["v0", "v1", "v2", "v3", "v4", "v1", "v0", "v5"];
        for (id, label) in ids.into_iter().zip(labels) {
            let value = SymVal::Opaque(SymInt::non_null(Int::from_i128(id)));
            assert_eq!(extractor.cell(&value, "t[0].c"), Ok(opaque_cell(label)));
        }
    });
}

#[test]
fn cells_and_tables_decode_by_type_and_position_and_reject_out_of_domain_or_misaligned_input() {
    with_empty_extractor(|extractor| {
        for (val, expected) in decoded_cells() {
            assert_eq!(extractor.cell(&val, "t[0].c"), Ok(expected));
        }
        for (val, ty, raw) in out_of_domain_values() {
            let out_of_domain =
                SolverError::ValueOutOfDomain { symbol: "t[0].c.val".into(), ty, raw };
            assert_eq!(extractor.cell(&val, "t[0].c"), Err(out_of_domain));
        }
        let row = sym_row(true, vec![SymVal::null_of_type(SqlType::Int)]);
        let table = sym_table(vec![col_meta(Some("t"), "a", SqlType::Int)], vec![row]);
        let names = |names: &[&str]| names.iter().copied().map(ColumnName::new).collect();
        assert_invariant_err(&extractor.table(&table, "t", names(&["a", "b"])));
        assert_invariant_err(&extractor.table(&table, "t", names(&["z"])));
        let matching = extractor.table(&table, "t", names(&["a"])).expect("aligned row");
        assert_eq!(matching.rows.len(), 1);
        assert_eq!(matching.rows[0].cells, vec![CellValue::Null]);
        let ids = ["orders", "customers"].map(|table| col_meta(Some(table), "id", SqlType::Int));
        let row = sym_row(true, vec![int_val(Some(10)), int_val(Some(20))]);
        let joined = sym_table(ids.into(), vec![row]);
        let extracted = extractor.table(&joined, "output", names(&["id", "id"]));
        let extracted = extracted.expect("join output with duplicate column names extracts");
        assert_eq!(extracted.columns, names(&["id", "id"]));
        assert_eq!(extracted.rows.len(), 1);
        assert_eq!(extracted.rows[0].cells, vec![CellValue::Int(10), CellValue::Int(20)]);
    });
}

#[test]
fn smt_integers_parse_as_i128_reject_malformed_numerals_and_evaluate_beyond_i64() {
    for (raw, expected) in [
        ("0", 0),
        ("123456789012345678901234567890", 123_456_789_012_345_678_901_234_567_890),
        ("(- 42)", -42),
        ("(- 123456789012345678901234567890)", -123_456_789_012_345_678_901_234_567_890),
        ("(- 170141183460469231731687303715884105728)", i128::MIN),
        ("170141183460469231731687303715884105727", i128::MAX),
        ("-99", -99),
    ] {
        assert_eq!(parse_smt_int(raw), Ok(expected), "{raw}");
    }
    let beyond_i128 =
        ["170141183460469231731687303715884105728", "(- 170141183460469231731687303715884105729)"];
    for raw in ["", "abc", "(- )", "(- -5)", "(-42)", "+5"].into_iter().chain(beyond_i128) {
        let malformed = SolverError::IntegerParseFailed { raw: raw.to_owned() };
        assert_eq!(parse_smt_int(raw), Err(malformed), "{raw}");
    }
    for value in [i128::from(i64::MAX) + 1_000_000, i128::from(i64::MIN) - 1_000_000] {
        let x = Int::new_const("x");
        let solver = Solver::new();
        solver.assert(x.eq(Int::from_i128(value)));
        assert_eq!(solver.check(), SatResult::Sat);
        assert_eq!(eval_int(&solver.get_model().expect("model must exist"), &x, "x"), Ok(value));
    }
}

fn model_value(value: &Real) -> Real {
    let solver = Solver::new();
    let x = Real::new_const("x");
    solver.assert(x.eq(value));
    assert_eq!(solver.check(), SatResult::Sat);
    solver.get_model().expect("model").eval(&x, true).expect("evaluated real")
}

#[test]
fn z3_prints_reals_as_smt_rationals_and_decides_the_postgresql_scale_grid_quickly() {
    let big = Real::from_rational_str("123456789012345678901234567890123456789012345", "1000")
        .expect("big rational");
    for (value, smt, approx) in [
        (Real::from_rational(0, 1), "0.0", "0"),
        (Real::from_rational(7, 1), "7.0", "7"),
        (Real::from_rational(-5, 1), "(- 5.0)", "-5"),
        (Real::from_rational(-5, 2), "(- (/ 5.0 2.0))", "-2.5"),
        (Real::from_rational(1, 8), "(/ 1.0 8.0)", "0.125"),
        (Real::from_rational(1, 3), "(/ 1.0 3.0)", "0.33333"),
        (
            big,
            "(/ 24691357802469135780246913578024691357802469.0 200.0)",
            "123456789012345678901234567890123456789012.345",
        ),
    ] {
        let evaluated = model_value(&value);
        assert_eq!(evaluated.to_string(), smt);
        assert_eq!(evaluated.approx(5), approx, "{smt}");
    }
    assert_eq!(model_value(&Real::from_rational(1, 8)).approx(2), "0.12");
    let shift = Real::from_int(&pow10_int(MAX_FRACTIONAL_DIGITS));
    for (copies, expected) in [(3, None), (2, Some("(/ 1.0 2.0)"))] {
        let solver = Solver::new();
        let x = Real::new_const("x");
        solver.assert(Real::mul(&[&x, &shift]).eq(Real::from_int(&Int::new_const("u"))));
        solver.assert(Real::add(&vec![&x; copies]).eq(Real::from_rational(1, 1)));
        let started = Instant::now();
        let result = solver.check();
        assert!(started.elapsed() < Duration::from_secs(5), "{copies}x = 1 took too long");
        let value = solver.get_model().and_then(|model| model.eval(&x, true));
        assert_eq!(value.map(|v| v.to_string()).as_deref(), expected);
        assert_eq!(result, if expected.is_some() { SatResult::Sat } else { SatResult::Unsat });
    }
}

#[test]
fn smt_reals_parse_plain_and_fraction_numerals_and_terminate_only_within_postgresql_scale() {
    let plain = |text: &str| Ok(SmtReal::Plain(text.to_owned()));
    let fraction = |den: &str| Ok(SmtReal::Fraction { denominator: den.to_owned() });
    assert_eq!(parse_smt_real("5.0"), plain("5.0"));
    assert_eq!(parse_smt_real("(- 5.0)"), plain("-5.0"));
    assert_eq!(parse_smt_real("0.25"), plain("0.25"));
    assert_eq!(parse_smt_real("(/ 1.0 8.0)"), fraction("8"));
    assert_eq!(parse_smt_real("(- (/ 5.0 2.0))"), fraction("2"));
    assert_eq!(parse_smt_real("(/ 7 40)"), fraction("40"));
    for bad in
        ["", "abc", "(- )", "(/ 1.0)", "(/ x 2.0)", "(/ 1.0 y)", "(root-obj (+ x 1) 1)", "-5.0"]
    {
        assert_eq!(parse_smt_real(bad), Err(SolverError::RealParseFailed { raw: bad.to_owned() }));
    }
    for (denominator, scale) in [("1", 0), ("2", 1), ("8", 3), ("5", 1), ("40", 3), ("1024", 10)] {
        assert_eq!(terminating_scale(denominator), Some(scale), "{denominator}");
    }
    assert_eq!(terminating_scale(&format!("1{}", "0".repeat(16_383))), Some(MAX_FRACTIONAL_DIGITS));
    for denominator in ["6", "0"] {
        assert_eq!(terminating_scale(denominator), None, "{denominator}");
    }
}

#[test]
fn numeric_cells_decode_postgresql_values_reject_other_kinds_and_request_needed_refinements() {
    with_empty_extractor(|extractor| {
        let cell_of = |value: SymNumericVal| SymVal::Numeric(SymNumeric::non_null(value));
        let huge = format!("-{}.{}", "9".repeat(45), "0".repeat(20) + "1");
        for text in ["-Infinity", "0", "12.5", "-0.001", "7", "Infinity", "NaN", huge.as_str()] {
            let cell = extractor.cell(&numeric_val(Some(text)), "t[0].n");
            assert_eq!(cell, Ok(numeric_cell(text)), "{text}");
        }
        assert_eq!(extractor.cell(&numeric_val(None), "t[0].n"), Ok(CellValue::Null));
        assert_eq!(extractor.refinement, None);
        for raw in [-1, 4, 7] {
            let bad = cell_of(SymNumericVal { kind: Int::from_i64(raw), ..numeric_sym("0") });
            let out_of_domain = SolverError::NumericKindOutOfDomain { raw: i128::from(raw) };
            assert_eq!(extractor.cell(&bad, "t[0].n"), Err(out_of_domain));
        }
        let tiny = Real::from_rational_str("1", &format!("1{}", "0".repeat(16_384))).expect("tiny");
        for value in [Real::from_rational(1, 3), tiny] {
            let unstorable = cell_of(SymNumericVal::finite(value, None));
            assert_eq!(extractor.cell(&unstorable, "t[0].n"), Ok(CellValue::Null));
            assert_eq!(extractor.refinement, Some(DecimalRefinement::Scale));
        }
        extractor.placeholder_pending_refinement(DecimalRefinement::ScaleAndMagnitude);
        let seventh = cell_of(SymNumericVal::finite(Real::from_rational(1, 7), None));
        assert_eq!(extractor.cell(&seventh, "t[0].n"), Ok(CellValue::Null));
        assert_eq!(extractor.refinement, Some(DecimalRefinement::ScaleAndMagnitude));
    });
}

#[test]
fn an_irrational_model_value_requests_a_scale_refinement() {
    let root = Real::new_const("root");
    let solver = Solver::new();
    solver.assert(Real::mul(&[&root, &root]).eq(Real::from_rational(2, 1)));
    assert_eq!(solver.check(), SatResult::Sat);
    let model = solver.get_model().expect("model");
    let reading = eval_decimal(&model, &root, "root");
    assert_eq!(reading, Ok(DecimalReading::NotStorable(DecimalRefinement::Scale)));
}

#[test]
fn plain_decimals_beyond_postgresql_limits_name_the_refinement_that_excludes_them() {
    let repeat = |digit: &str, count: u32| digit.repeat(usize::try_from(count).expect("fits"));
    let widest =
        format!("{}.{}", repeat("9", MAX_INTEGER_DIGITS), repeat("9", MAX_FRACTIONAL_DIGITS));
    let exact = read_plain_decimal(&widest, "raw").expect("widest PostgreSQL value reads");
    assert!(matches!(exact, DecimalReading::Exact(_)));
    let too_long = format!("-1{}.0", repeat("0", MAX_INTEGER_DIGITS));
    let too_fine = format!("0.{}1", repeat("0", MAX_FRACTIONAL_DIGITS));
    for (text, refinement) in
        [(too_long, DecimalRefinement::ScaleAndMagnitude), (too_fine, DecimalRefinement::Scale)]
    {
        assert_eq!(read_plain_decimal(&text, "raw"), Ok(DecimalReading::NotStorable(refinement)));
    }
    let malformed = Err(SolverError::RealParseFailed { raw: String::from("raw") });
    assert_eq!(read_plain_decimal("1.2.3", "raw"), malformed);
}
