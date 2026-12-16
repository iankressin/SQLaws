use crate::test_support::*;

use super::{OpaqueDecoder, eval_int, parse_smt_int};

fn decoded_cells() -> [(SymVal, CellValue); 14] {
    let opaque = |label: &str| CellValue::Opaque(String::from(label));
    let text = |label: &str| CellValue::Text(String::from(label));
    let day = civil_date(2026, 11, 1);
    let (noon, infinity) = (civil_timestamp(-4713, 11, 24, 12), Timestamp::INFINITY);
    [
        (opaque_val(Some(9)), opaque("v0")),
        (text_val(Some(9)), text("s0")),
        (opaque_val(Some(-3)), opaque("v1")),
        (opaque_val(None), CellValue::Null),
        (opaque_val(Some(9)), opaque("v0")),
        (text_val(Some(-3)), text("s1")),
        (opaque_val(Some(-3)), opaque("v1")),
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
fn cells_and_tables_decode_by_type_and_position_and_reject_out_of_domain_or_misaligned_input() {
    with_empty_extractor(|extractor| {
        for (val, expected) in decoded_cells() {
            assert_eq!(extractor.cell(&val, "t[0].c"), Ok(expected));
        }
        for (val, ty, raw) in out_of_domain_values() {
            let symbol = String::from("t[0].c.val");
            let out_of_domain = SolverError::ValueOutOfDomain { symbol, ty, raw };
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
    let mut decoder = OpaqueDecoder::default();
    let first_seen = [(42, "v0"), (-7, "v1"), (i128::MAX, "v2"), (i128::MIN, "v3"), (0, "v4")];
    for (raw, label) in first_seen.into_iter().chain([(-7, "v1"), (42, "v0")]) {
        assert_eq!(decoder.decode(raw), label, "{raw}");
    }
    assert_eq!(decoder.labels.len(), 5);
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
