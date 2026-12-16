use sqlws_ir::numeric::MAX_INTEGER_DIGITS;
use sqlws_ir::{
    Catalog, ColumnDef, ColumnName, ColumnType, Date, NumericTypmod, SqlType, TableName,
    TableSchema, Timestamp,
};
use z3::ast::{Bool, Int, Real};
use z3::{SatResult, Solver};

use crate::domain::{DecimalRefinement, InputDomain};
use crate::sym::{NumericKind, SymNumericVal, SymVal};
use crate::test_support::{civil_timestamp, numeric_sym};
use crate::z3_ops::pow10_int;

use super::{alloc_input_tables, decimal_refinement_constraints, unconstrained_numeric_cells};

fn column_def(name: &str, ty: SqlType, nullable: bool) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty: ty.into(), nullable }
}

fn catalog<const N: usize>(tables: [(&str, Vec<ColumnDef>); N]) -> Catalog {
    let table = |(name, columns)| (TableName::public(name), TableSchema { columns });
    Catalog { tables: tables.into_iter().map(table).collect() }
}

fn table_t(columns: Vec<ColumnDef>) -> Catalog {
    catalog([("t", columns)])
}

fn sample_catalog() -> Catalog {
    let children =
        vec![column_def("code", SqlType::Text, true), column_def("flag", SqlType::Bool, false)];
    catalog([("parents", vec![column_def("code", SqlType::Text, false)]), ("children", children)])
}

fn temporal_catalog() -> Catalog {
    table_t(vec![
        column_def("d", SqlType::Date, true),
        column_def("ts", SqlType::Timestamp, true),
        column_def("tz", SqlType::TimestampTz, false),
        column_def("n", SqlType::Int, true),
    ])
}

fn check(constraints: &[Bool], extra: impl IntoIterator<Item = Bool>) -> SatResult {
    let solver = Solver::new();
    for constraint in constraints.iter().cloned().chain(extra) {
        solver.assert(&constraint);
    }
    solver.check()
}

fn sat(constraints: &[Bool], extra: impl IntoIterator<Item = Bool>) -> bool {
    check(constraints, extra) == SatResult::Sat
}

fn admits(constraints: &[Bool], term: &Int, value: i128) -> bool {
    sat(constraints, [term.eq(Int::from_i128(value))])
}

fn temporal_term(val: &SymVal) -> &Int {
    let (SymVal::Date(sym) | SymVal::Timestamp(sym) | SymVal::TimestampTz(sym)) = val else {
        panic!("expected a temporal value, got {}", val.sql_type());
    };
    &sym.val
}

fn domain_edges([neg_infinity, min, max, infinity]: [i128; 4]) -> Vec<(i128, bool)> {
    let admitted = [neg_infinity, min, 0, max, infinity].map(|value| (value, true));
    let rejected = [neg_infinity - 1, neg_infinity + 1, min - 1, max + 1, infinity - 1];
    admitted.into_iter().chain(rejected.map(|value| (value, false))).collect()
}

fn timestamp_edges(min: Timestamp, max: Timestamp) -> Vec<(i128, bool)> {
    domain_edges(
        [Timestamp::NEG_INFINITY, min, max, Timestamp::INFINITY].map(|ts| ts.micros().into()),
    )
}

fn assert_temporal_domain(domain: InputDomain, timestamp_cases: &[(i128, bool)]) {
    let (inputs, constraints) = alloc_input_tables(&temporal_catalog(), 1, domain);
    let row = &inputs[&TableName::public("t")].rows[0];
    let days = |date: Date| i128::from(date.days());
    let date_edges =
        domain_edges([Date::NEG_INFINITY, Date::MIN, Date::MAX, Date::INFINITY].map(days));
    for (col_idx, edges) in [(0, &date_edges[..]), (1, timestamp_cases), (2, timestamp_cases)] {
        let term = temporal_term(&row.vals[col_idx]);
        for &(value, expected) in edges {
            assert_eq!(admits(&constraints, term, value), expected, "column {col_idx} = {value}");
        }
    }
}

#[test]
fn alloc_input_tables_enforces_prefix_packed_symmetry_and_not_null() {
    let (inputs, constraints) = alloc_input_tables(&sample_catalog(), 2, InputDomain::POSTGRES);
    let parents = &inputs[&TableName::public("parents")];
    assert_eq!(parents.rows.len(), 2);
    let gap_before_row_1 = [parents.rows[1].present.clone(), parents.rows[0].present.not()];
    assert_eq!(check(&constraints, gap_before_row_1), SatResult::Unsat);
    let null_code = [parents.rows[0].present.clone(), parents.rows[0].vals[0].is_null().clone()];
    assert_eq!(check(&constraints, null_code), SatResult::Unsat);
}

#[test]
fn temporal_columns_admit_only_the_finite_range_and_the_two_infinities() {
    assert_temporal_domain(InputDomain::POSTGRES, &timestamp_edges(Timestamp::MIN, Timestamp::MAX));
}

#[test]
fn domain_constraints_are_added_once_per_temporal_cell_and_hold_for_null_cells() {
    let (inputs, constraints) = alloc_input_tables(&temporal_catalog(), 2, InputDomain::POSTGRES);
    let (symmetry, tz_not_null, temporal_cells) = (1, 2, 3 * 2);
    assert_eq!(constraints.len(), symmetry + tz_not_null + temporal_cells);

    let (_, int_bool_text_constraints) =
        alloc_input_tables(&sample_catalog(), 2, InputDomain::POSTGRES);
    let (symmetry_per_table, not_null_cells) = (2, 2 * 2);
    assert_eq!(int_bool_text_constraints.len(), symmetry_per_table + not_null_cells);

    let date = &inputs[&TableName::public("t")].rows[0].vals[0];
    let out_of_range = temporal_term(date).eq(Int::from_i64(i64::from(i32::MAX) - 1));
    assert_eq!(check(&constraints, [date.is_null().clone(), out_of_range]), SatResult::Unsat);
}

fn opaque_term(val: &SymVal) -> &Int {
    let SymVal::Opaque(sym) = val else {
        panic!("expected an opaque value, got {}", val.sql_type());
    };
    &sym.val
}

#[test]
fn opaque_columns_allocate_unconstrained_integer_ids() {
    let columns =
        vec![column_def("id", SqlType::Opaque, false), column_def("ref", SqlType::Opaque, true)];
    let (inputs, constraints) = alloc_input_tables(&table_t(columns), 2, InputDomain::POSTGRES);
    let (symmetry, id_not_null) = (1, 2);
    assert_eq!(constraints.len(), symmetry + id_not_null);

    let rows = &inputs[&TableName::public("t")].rows;
    assert!(rows.iter().flat_map(|row| &row.vals).all(|val| val.sql_type() == SqlType::Opaque));
    for value in [i128::from(i64::MIN) - 1, -1, 0, 7, i128::from(i64::MAX) + 1] {
        assert!(admits(&constraints, opaque_term(&rows[0].vals[0]), value), "{value}");
        assert!(admits(&constraints, opaque_term(&rows[1].vals[1]), value), "{value}");
    }
}

#[test]
fn narrowed_domain_bounds_only_finite_timestamps_and_keeps_infinities_and_dates() {
    let (min, max) = (civil_timestamp(1900, 1, 1, 0), civil_timestamp(2100, 1, 1, 0));
    let domain = InputDomain::with_finite_timestamp_range(min, max).expect("valid range");
    let postgres_extremes =
        [(Timestamp::MIN.micros().into(), false), (Timestamp::MAX.micros().into(), false)];
    let mut cases = timestamp_edges(min, max);
    cases.extend(postgres_extremes);
    assert_temporal_domain(domain, &cases);
}

fn numeric_catalog() -> Catalog {
    let typmod_col = |name: &str, precision: u16, scale: i16| ColumnDef {
        ty: ColumnType::numeric(Some(NumericTypmod::new(precision, scale).expect("valid typmod"))),
        ..column_def(name, SqlType::Numeric, true)
    };
    table_t(vec![
        column_def("free", SqlType::Numeric, true),
        typmod_col("money", 5, 2),
        typmod_col("thousands", 2, -3),
        typmod_col("tiny", 3, 5),
        typmod_col("wide", 30, 2),
    ])
}

fn numeric_cell(val: &SymVal) -> &SymNumericVal {
    &val.as_numeric().expect("numeric cell").val
}

type NumericColumnCases<'a> = (usize, &'a [&'a str], &'a [&'a str]);

fn assert_numeric_domain(domain: InputDomain, column_cases: &[NumericColumnCases<'_>]) {
    let (inputs, constraints) = alloc_input_tables(&numeric_catalog(), 1, domain);
    let row = &inputs[&TableName::public("t")].rows[0];
    for &(col_idx, admitted, rejected) in column_cases {
        let cell = numeric_cell(&row.vals[col_idx]);
        let cases = admitted.iter().map(|value| (value, true));
        for (value, expected) in cases.chain(rejected.iter().map(|value| (value, false))) {
            let admits = sat(&constraints, [cell.equals(&numeric_sym(value))]);
            assert_eq!(admits, expected, "column {col_idx} = {value}");
        }
    }
}

#[test]
fn postgres_numeric_columns_admit_exactly_the_values_their_typmod_stores() {
    let huge = format!("{}.{}", "9".repeat(50), "1".repeat(30));
    let free = ["-Infinity", "Infinity", "NaN", "0.001", huge.as_str()];
    let money_rejected = ["1000", "0.001", "Infinity", "-Infinity"];
    assert_numeric_domain(
        InputDomain::POSTGRES,
        &[
            (0, &free, &[]),
            (1, &["999.99", "-999.99", "NaN", "0"], &money_rejected),
            (2, &["12000", "-99000", "NaN"], &["100000", "12500", "1"]),
            (3, &["0.00999", "-0.0012"], &["0.01", "0.000001"]),
        ],
    );
}

#[test]
fn unconstrained_postgres_numeric_kind_stays_in_range_and_special_values_are_canonical() {
    let (inputs, constraints) = alloc_input_tables(&numeric_catalog(), 1, InputDomain::POSTGRES);
    let cell = numeric_cell(&inputs[&TableName::public("t")].rows[0].vals[0]);
    let kind_four = cell.kind.eq(Int::from_i64(4));
    let kind_minus_one = cell.kind.eq(Int::from_i64(-1));
    let infinite_with_payload = Bool::and(&[
        &cell.is_kind(NumericKind::Infinity),
        &cell.finite.eq(Real::from_rational(5, 1)),
    ]);
    for unsatisfiable in [kind_four, kind_minus_one, infinite_with_payload] {
        assert_eq!(check(&constraints, [unsatisfiable]), SatResult::Unsat);
    }
    let third = Bool::and(&[
        &cell.is_kind(NumericKind::Finite),
        &cell.finite.eq(Real::from_rational(1, 3)),
    ]);
    assert_eq!(check(&constraints, [third]), SatResult::Sat);
}

#[test]
fn bounded_numeric_domain_is_finite_and_caps_precision() {
    let domain = InputDomain::POSTGRES.with_bounded_numeric(18, 6).expect("valid domain");
    let free_rejected = ["1234567890123.123456", "0.0000001", "NaN", "Infinity"];
    assert_numeric_domain(
        domain,
        &[
            (0, &["123456789012.123456", "-999999999999.999999"], &free_rejected),
            (1, &["999.99"], &["NaN", "1000"]),
            (4, &["9999999999999999.99"], &["10000000000000000", "0.001"]),
        ],
    );
}

#[test]
fn unconstrained_numeric_cells_are_the_postgres_domain_cells_without_typmod() {
    let (inputs, _) = alloc_input_tables(&numeric_catalog(), 2, InputDomain::POSTGRES);
    let cells = unconstrained_numeric_cells(&numeric_catalog(), &inputs, InputDomain::POSTGRES)
        .expect("cells resolve");
    let names: Vec<&str> = cells.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, vec!["t0_public.t__r0__c0_free", "t0_public.t__r1__c0_free"]);
    let bounded = InputDomain::POSTGRES.with_bounded_numeric(18, 6).expect("valid domain");
    let cells =
        unconstrained_numeric_cells(&numeric_catalog(), &inputs, bounded).expect("cells resolve");
    assert!(cells.is_empty());
}

fn free_finite_cell() -> SymNumericVal {
    SymNumericVal { kind: NumericKind::Finite.ast(), finite: Real::new_const("free") }
}

fn decimal_parts(text: &str) -> (String, String) {
    let Some((integer, fraction)) = text.split_once('.') else {
        return (text.to_owned(), String::from("1"));
    };
    (format!("{integer}{fraction}"), format!("1{}", "0".repeat(fraction.len())))
}

#[test]
fn scale_refinement_admits_exactly_the_decimals_with_at_most_16383_fractional_digits() {
    let free = free_finite_cell();
    let constraints =
        decimal_refinement_constraints(&[(String::from("free"), &free)], DecimalRefinement::Scale);
    assert_eq!(constraints.len(), 1);
    let finest = format!("0.{}1", "0".repeat(16_382));
    let too_fine = format!("0.{}1", "0".repeat(16_383));
    let large = format!("1{}", "0".repeat(1_000));
    for (value, expected) in
        [("0.5", true), (finest.as_str(), true), (too_fine.as_str(), false), (large.as_str(), true)]
    {
        let (numerator, denominator) = decimal_parts(value);
        let exact = Real::from_rational_str(&numerator, &denominator).expect("rational");
        assert_eq!(sat(&constraints, [free.finite.eq(&exact)]), expected, "{value}");
    }
    let third = free.finite.eq(Real::from_rational(1, 3));
    assert_eq!(check(&constraints, [third]), SatResult::Unsat);
}

#[test]
fn magnitude_refinement_also_bounds_integer_digits() {
    let free = free_finite_cell();
    let cells = [(String::from("free"), &free)];
    let constraints = decimal_refinement_constraints(&cells, DecimalRefinement::ScaleAndMagnitude);
    assert_eq!(constraints.len(), 2);
    let limit = Real::from_int(&pow10_int(MAX_INTEGER_DIGITS));
    let widest = Real::sub(&[&Real::from_rational(1, 2), &limit]);
    for (value, expected) in [(widest, true), (limit.clone(), false), (limit.unary_minus(), false)]
    {
        assert_eq!(sat(&constraints[1..], [free.finite.eq(&value)]), expected);
    }
}
