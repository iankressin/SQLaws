use std::collections::BTreeMap;

use sqlws_ir::numeric::MAX_INTEGER_DIGITS;
use sqlws_ir::{
    Catalog, ColumnDef, ColumnName, ColumnType, Date, NumericTypmod, SqlType, TableName,
    TableSchema, Timestamp,
};
use z3::ast::{Bool, Int, Real};
use z3::{Config, SatResult, Solver};

use crate::domain::{DecimalRefinement, InputDomain};
use crate::sym::{NumericKind, SymNumericVal, SymVal};
use crate::test_support::{civil_timestamp, numeric_sym};
use crate::z3_ops::pow10_int;

use super::{alloc_input_tables, decimal_refinement_constraints, unconstrained_numeric_cells};

fn column_def(name: &str, ty: SqlType, nullable: bool) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty: ty.into(), nullable }
}

fn sample_catalog() -> Catalog {
    let mut tables = BTreeMap::new();
    tables.insert(
        TableName::public("parents"),
        TableSchema { columns: vec![column_def("code", SqlType::Text, false)] },
    );
    tables.insert(
        TableName::public("children"),
        TableSchema {
            columns: vec![
                column_def("code", SqlType::Text, true),
                column_def("flag", SqlType::Bool, false),
            ],
        },
    );
    Catalog { tables }
}

#[test]
fn alloc_input_tables_enforces_prefix_packed_symmetry_and_not_null() {
    z3::with_z3_config(&Config::new(), || {
        let catalog = sample_catalog();
        let (inputs, constraints) = alloc_input_tables(&catalog, 2, InputDomain::POSTGRES);
        let parents = &inputs[&TableName::public("parents")];
        assert_eq!(parents.rows.len(), 2);

        let solver = Solver::new();
        for constraint in &constraints {
            solver.assert(constraint);
        }
        solver.assert(&parents.rows[1].present);
        solver.assert(parents.rows[0].present.not());
        assert_eq!(solver.check(), SatResult::Unsat);

        let null_solver = Solver::new();
        for constraint in &constraints {
            null_solver.assert(constraint);
        }
        null_solver.assert(&parents.rows[0].present);
        null_solver.assert(parents.rows[0].vals[0].is_null());
        assert_eq!(null_solver.check(), SatResult::Unsat);
    });
}

fn temporal_catalog() -> Catalog {
    let columns = vec![
        column_def("d", SqlType::Date, true),
        column_def("ts", SqlType::Timestamp, true),
        column_def("tz", SqlType::TimestampTz, false),
        column_def("n", SqlType::Int, true),
    ];
    Catalog { tables: BTreeMap::from([(TableName::public("t"), TableSchema { columns })]) }
}

fn temporal_term(val: &SymVal) -> &Int {
    match val {
        SymVal::Date(sym) | SymVal::Timestamp(sym) | SymVal::TimestampTz(sym) => &sym.val,
        SymVal::Int(_)
        | SymVal::Bool(_)
        | SymVal::Text(_)
        | SymVal::Numeric(_)
        | SymVal::Opaque(_) => {
            panic!("expected a temporal value, got {}", val.sql_type())
        }
    }
}

fn admits(constraints: &[Bool], term: &Int, value: i128) -> bool {
    let solver = Solver::new();
    for constraint in constraints {
        solver.assert(constraint);
    }
    solver.assert(term.eq(Int::from_i128(value)));
    solver.check() == SatResult::Sat
}

fn domain_edges(neg_infinity: i128, min: i128, max: i128, infinity: i128) -> [(i128, bool); 10] {
    [
        (neg_infinity - 1, false),
        (neg_infinity, true),
        (neg_infinity + 1, false),
        (min - 1, false),
        (min, true),
        (0, true),
        (max, true),
        (max + 1, false),
        (infinity - 1, false),
        (infinity, true),
    ]
}

#[test]
fn temporal_columns_admit_only_the_finite_range_and_the_two_infinities() {
    z3::with_z3_config(&Config::new(), || {
        let (inputs, constraints) =
            alloc_input_tables(&temporal_catalog(), 1, InputDomain::POSTGRES);
        let row = &inputs[&TableName::public("t")].rows[0];
        let date_edges = domain_edges(
            Date::NEG_INFINITY.days().into(),
            Date::MIN.days().into(),
            Date::MAX.days().into(),
            Date::INFINITY.days().into(),
        );
        let timestamp_edges = domain_edges(
            Timestamp::NEG_INFINITY.micros().into(),
            Timestamp::MIN.micros().into(),
            Timestamp::MAX.micros().into(),
            Timestamp::INFINITY.micros().into(),
        );
        for (col_idx, edges) in [(0, date_edges), (1, timestamp_edges), (2, timestamp_edges)] {
            let term = temporal_term(&row.vals[col_idx]);
            for (value, expected) in edges {
                assert_eq!(
                    admits(&constraints, term, value),
                    expected,
                    "column {col_idx} = {value}"
                );
            }
        }
    });
}

#[test]
fn domain_constraints_are_added_once_per_temporal_cell_and_hold_for_null_cells() {
    z3::with_z3_config(&Config::new(), || {
        let (inputs, constraints) =
            alloc_input_tables(&temporal_catalog(), 2, InputDomain::POSTGRES);
        let symmetry = 1;
        let tz_not_null = 2;
        let temporal_cells = 3 * 2;
        assert_eq!(constraints.len(), symmetry + tz_not_null + temporal_cells);

        let (_, int_bool_text_constraints) =
            alloc_input_tables(&sample_catalog(), 2, InputDomain::POSTGRES);
        let symmetry_per_table = 2;
        let not_null_cells = 2 * 2;
        assert_eq!(int_bool_text_constraints.len(), symmetry_per_table + not_null_cells);

        let row = &inputs[&TableName::public("t")].rows[0];
        let solver = Solver::new();
        for constraint in &constraints {
            solver.assert(constraint);
        }
        solver.assert(row.vals[0].is_null());
        solver.assert(temporal_term(&row.vals[0]).eq(Int::from_i64(i64::from(i32::MAX) - 1)));
        assert_eq!(solver.check(), SatResult::Unsat);
    });
}

fn opaque_term(val: &SymVal) -> &Int {
    match val {
        SymVal::Opaque(sym) => &sym.val,
        SymVal::Int(_)
        | SymVal::Bool(_)
        | SymVal::Text(_)
        | SymVal::Date(_)
        | SymVal::Timestamp(_)
        | SymVal::TimestampTz(_)
        | SymVal::Numeric(_) => panic!("expected an opaque value, got {}", val.sql_type()),
    }
}

#[test]
fn opaque_columns_allocate_unconstrained_integer_ids() {
    z3::with_z3_config(&Config::new(), || {
        let columns = vec![
            column_def("id", SqlType::Opaque, false),
            column_def("ref", SqlType::Opaque, true),
        ];
        let catalog =
            Catalog { tables: BTreeMap::from([(TableName::public("t"), TableSchema { columns })]) };
        let (inputs, constraints) = alloc_input_tables(&catalog, 2, InputDomain::POSTGRES);
        let symmetry = 1;
        let id_not_null = 2;
        assert_eq!(constraints.len(), symmetry + id_not_null);

        let rows = &inputs[&TableName::public("t")].rows;
        assert!(rows.iter().flat_map(|row| &row.vals).all(|val| val.sql_type() == SqlType::Opaque));
        for value in [i128::from(i64::MIN) - 1, -1, 0, 7, i128::from(i64::MAX) + 1] {
            assert!(admits(&constraints, opaque_term(&rows[0].vals[0]), value), "{value}");
            assert!(admits(&constraints, opaque_term(&rows[1].vals[1]), value), "{value}");
        }
    });
}

#[test]
fn narrowed_domain_bounds_only_finite_timestamps_and_keeps_infinities_and_dates() {
    z3::with_z3_config(&Config::new(), || {
        let (min, max) = (civil_timestamp(1900, 1, 1, 0), civil_timestamp(2100, 1, 1, 0));
        let domain = InputDomain::with_finite_timestamp_range(min, max).expect("valid range");
        let (inputs, constraints) = alloc_input_tables(&temporal_catalog(), 1, domain);
        let row = &inputs[&TableName::public("t")].rows[0];
        let date_edges = domain_edges(
            Date::NEG_INFINITY.days().into(),
            Date::MIN.days().into(),
            Date::MAX.days().into(),
            Date::INFINITY.days().into(),
        );
        let narrowed_edges = domain_edges(
            Timestamp::NEG_INFINITY.micros().into(),
            min.micros().into(),
            max.micros().into(),
            Timestamp::INFINITY.micros().into(),
        );
        let postgres_extremes =
            [(Timestamp::MIN.micros().into(), false), (Timestamp::MAX.micros().into(), false)];
        let timestamp_cases: Vec<(i128, bool)> =
            narrowed_edges.into_iter().chain(postgres_extremes).collect();
        for (col_idx, edges) in
            [(0, date_edges.to_vec()), (1, timestamp_cases.clone()), (2, timestamp_cases)]
        {
            let term = temporal_term(&row.vals[col_idx]);
            for (value, expected) in edges {
                assert_eq!(
                    admits(&constraints, term, value),
                    expected,
                    "column {col_idx} = {value}"
                );
            }
        }
    });
}

fn numeric_catalog() -> Catalog {
    let typmod_col = |name: &str, precision: u16, scale: i16| ColumnDef {
        ty: ColumnType::numeric(Some(NumericTypmod::new(precision, scale).expect("valid typmod"))),
        ..column_def(name, SqlType::Numeric, true)
    };
    let columns = vec![
        column_def("free", SqlType::Numeric, true),
        typmod_col("money", 5, 2),
        typmod_col("thousands", 2, -3),
        typmod_col("tiny", 3, 5),
        typmod_col("wide", 30, 2),
    ];
    Catalog { tables: BTreeMap::from([(TableName::public("t"), TableSchema { columns })]) }
}

fn numeric_cell(val: &SymVal) -> &SymNumericVal {
    &val.as_numeric().expect("numeric cell").val
}

fn admits_numeric(constraints: &[Bool], cell: &SymNumericVal, value: &str) -> bool {
    let solver = Solver::new();
    for constraint in constraints {
        solver.assert(constraint);
    }
    solver.assert(cell.equals(&numeric_sym(value)));
    solver.check() == SatResult::Sat
}

fn assert_numeric_domain(domain: InputDomain, column_cases: &[(usize, &[(&str, bool)])]) {
    let (inputs, constraints) = alloc_input_tables(&numeric_catalog(), 1, domain);
    let row = &inputs[&TableName::public("t")].rows[0];
    for &(col_idx, cases) in column_cases {
        let cell = numeric_cell(&row.vals[col_idx]);
        for &(value, expected) in cases {
            assert_eq!(
                admits_numeric(&constraints, cell, value),
                expected,
                "column {col_idx} = {value}"
            );
        }
    }
}

#[test]
fn postgres_numeric_columns_admit_exactly_the_values_their_typmod_stores() {
    z3::with_z3_config(&Config::new(), || {
        let huge = format!("{}.{}", "9".repeat(50), "1".repeat(30));
        let free: &[(&str, bool)] = &[
            ("-Infinity", true),
            ("Infinity", true),
            ("NaN", true),
            ("0.001", true),
            (&huge, true),
        ];
        let money: &[(&str, bool)] = &[
            ("999.99", true),
            ("-999.99", true),
            ("NaN", true),
            ("0", true),
            ("1000", false),
            ("0.001", false),
            ("Infinity", false),
            ("-Infinity", false),
        ];
        let thousands: &[(&str, bool)] = &[
            ("12000", true),
            ("-99000", true),
            ("NaN", true),
            ("100000", false),
            ("12500", false),
            ("1", false),
        ];
        let tiny: &[(&str, bool)] =
            &[("0.00999", true), ("-0.0012", true), ("0.01", false), ("0.000001", false)];
        assert_numeric_domain(
            InputDomain::POSTGRES,
            &[(0, free), (1, money), (2, thousands), (3, tiny)],
        );
    });
}

#[test]
fn unconstrained_postgres_numeric_kind_stays_in_range_and_special_values_are_canonical() {
    z3::with_z3_config(&Config::new(), || {
        let (inputs, constraints) =
            alloc_input_tables(&numeric_catalog(), 1, InputDomain::POSTGRES);
        let cell = numeric_cell(&inputs[&TableName::public("t")].rows[0].vals[0]);
        let with = |extra: Bool| {
            let solver = Solver::new();
            for constraint in &constraints {
                solver.assert(constraint);
            }
            solver.assert(extra);
            solver.check()
        };
        assert_eq!(with(cell.kind.eq(Int::from_i64(4))), SatResult::Unsat);
        assert_eq!(with(cell.kind.eq(Int::from_i64(-1))), SatResult::Unsat);
        let infinite_with_payload = Bool::and(&[
            &cell.is_kind(NumericKind::Infinity),
            &cell.finite.eq(Real::from_rational(5, 1)),
        ]);
        assert_eq!(with(infinite_with_payload), SatResult::Unsat);
        let third = Bool::and(&[
            &cell.is_kind(NumericKind::Finite),
            &cell.finite.eq(Real::from_rational(1, 3)),
        ]);
        assert_eq!(with(third), SatResult::Sat);
    });
}

#[test]
fn bounded_numeric_domain_is_finite_and_caps_precision() {
    z3::with_z3_config(&Config::new(), || {
        let domain = InputDomain::POSTGRES.with_bounded_numeric(18, 6).expect("valid domain");
        let free: &[(&str, bool)] = &[
            ("123456789012.123456", true),
            ("-999999999999.999999", true),
            ("1234567890123.123456", false),
            ("0.0000001", false),
            ("NaN", false),
            ("Infinity", false),
        ];
        let money: &[(&str, bool)] = &[("999.99", true), ("NaN", false), ("1000", false)];
        let wide: &[(&str, bool)] =
            &[("9999999999999999.99", true), ("10000000000000000", false), ("0.001", false)];
        assert_numeric_domain(domain, &[(0, free), (1, money), (4, wide)]);
    });
}

#[test]
fn unconstrained_numeric_cells_are_the_postgres_domain_cells_without_typmod() {
    z3::with_z3_config(&Config::new(), || {
        let (inputs, _) = alloc_input_tables(&numeric_catalog(), 2, InputDomain::POSTGRES);
        let cells = unconstrained_numeric_cells(&numeric_catalog(), &inputs, InputDomain::POSTGRES)
            .expect("cells resolve");
        let names: Vec<&str> = cells.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["t0_public.t__r0__c0_free", "t0_public.t__r1__c0_free"]);
        let bounded = InputDomain::POSTGRES.with_bounded_numeric(18, 6).expect("valid domain");
        let cells = unconstrained_numeric_cells(&numeric_catalog(), &inputs, bounded)
            .expect("cells resolve");
        assert!(cells.is_empty());
    });
}

#[test]
fn scale_refinement_admits_exactly_the_decimals_with_at_most_16383_fractional_digits() {
    z3::with_z3_config(&Config::new(), || {
        let free =
            SymNumericVal { kind: NumericKind::Finite.ast(), finite: Real::new_const("free") };
        let cells = vec![(String::from("free"), &free)];
        let constraints = decimal_refinement_constraints(&cells, DecimalRefinement::Scale);
        assert_eq!(constraints.len(), 1);
        let finest = format!("0.{}1", "0".repeat(16_382));
        let too_fine = format!("0.{}1", "0".repeat(16_383));
        let large = format!("1{}", "0".repeat(1_000));
        for (value, expected) in [
            ("0.5", true),
            (finest.as_str(), true),
            (too_fine.as_str(), false),
            (large.as_str(), true),
        ] {
            let solver = Solver::new();
            for constraint in &constraints {
                solver.assert(constraint);
            }
            let (numerator, denominator) = decimal_parts(value);
            let exact = Real::from_rational_str(&numerator, &denominator).expect("rational");
            solver.assert(free.finite.eq(&exact));
            assert_eq!(solver.check() == SatResult::Sat, expected, "{value}");
        }
        let solver = Solver::new();
        for constraint in &constraints {
            solver.assert(constraint);
        }
        solver.assert(free.finite.eq(Real::from_rational(1, 3)));
        assert_eq!(solver.check(), SatResult::Unsat);
    });
}

fn decimal_parts(text: &str) -> (String, String) {
    let Some((integer, fraction)) = text.split_once('.') else {
        return (text.to_owned(), String::from("1"));
    };
    (format!("{integer}{fraction}"), format!("1{}", "0".repeat(fraction.len())))
}

#[test]
fn magnitude_refinement_also_bounds_integer_digits() {
    z3::with_z3_config(&Config::new(), || {
        let free =
            SymNumericVal { kind: NumericKind::Finite.ast(), finite: Real::new_const("free") };
        let cells = vec![(String::from("free"), &free)];
        let constraints =
            decimal_refinement_constraints(&cells, DecimalRefinement::ScaleAndMagnitude);
        assert_eq!(constraints.len(), 2);
        let magnitude = &constraints[1];
        let limit = Real::from_int(&pow10_int(MAX_INTEGER_DIGITS));
        let widest = Real::sub(&[&Real::from_rational(1, 2), &limit]);
        for (value, expected) in
            [(widest, true), (limit.clone(), false), (limit.unary_minus(), false)]
        {
            let solver = Solver::new();
            solver.assert(magnitude);
            solver.assert(free.finite.eq(&value));
            assert_eq!(solver.check() == SatResult::Sat, expected);
        }
    });
}
