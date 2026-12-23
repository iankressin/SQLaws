use super::*;

fn scales(data: &str) -> Db {
    db(&[("t", "one numeric(5,1), two numeric(10,2), whole numeric(5,0), free numeric", data)])
}

#[test]
fn duckdb_keeps_mixed_scale_decimal_and_hugeint_arithmetic_in_exact_decimals() {
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let cases = [
        ("CAST(1 AS DECIMAL(38, 6)) + CAST(1 AS DECIMAL(38, 1))", "DECIMAL(38,6)"),
        ("CAST(1 AS DECIMAL(38, 6)) - CAST(1 AS DECIMAL(38, 12))", "DECIMAL(38,12)"),
        ("CAST(1 AS HUGEINT) + CAST(1 AS DECIMAL(38, 6))", "DECIMAL(38,6)"),
        ("CAST(1 AS HUGEINT) - CAST(1 AS DECIMAL(38, 0))", "DECIMAL(38,0)"),
        ("- CAST(1 AS DECIMAL(38, 2))", "DECIMAL(38,2)"),
        ("CAST(1 AS HUGEINT) < CAST(1 AS DECIMAL(38, 6))", "BOOLEAN"),
        ("sum(CAST(1 AS DECIMAL(38, 3)))", "DECIMAL(38,3)"),
        ("sum(CAST(1 AS DECIMAL(38, 0)))", "DECIMAL(38,0)"),
        ("sum(CAST(1 AS HUGEINT))", "HUGEINT"),
    ];
    for (expression, expected) in cases {
        let typed = session.query_current(&format!("SELECT typeof({expression}) AS ty"));
        assert_eq!(typed, Ok(rows("ty", &format!("'{expected}'"))), "typeof({expression})");
    }
    let exact = session.query_current(concat!(
        "SELECT CAST('999999999999.999999' AS DECIMAL(38, 6)) ",
        "+ CAST('0.000000000001' AS DECIMAL(38, 12)) + CAST(5 AS HUGEINT) AS total",
    ));
    assert_eq!(exact, Ok(rows("total", "1000000000004.999999000001")));
}

#[test]
fn duckdb_rounds_decimal_casts_half_away_from_zero_like_postgresql() {
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let cases = [
        ("HUGEINT", [("2.5", "3"), ("-2.5", "-3"), ("2.499999", "2"), ("-0.5", "-1")]),
        ("numeric(38,2)", [("1.005", "1.01"), ("-1.005", "-1.01"), ("1.0049", "1"), ("7", "7")]),
    ];
    for (target, values) in cases {
        for (value, rounded) in values {
            let cast = format!("CAST(CAST('{value}' AS DECIMAL(38, 6)) AS {target})");
            let sql = format!("SELECT {cast} = CAST('{rounded}' AS DECIMAL(38, 6)) AS same");
            assert_eq!(session.query_current(&sql), Ok(rows("same", "true")), "{cast}");
        }
    }
}

#[test]
fn numeric_columns_use_full_width_decimals_and_round_trip_canonically() {
    let input_rows = [
        "1.0 1.0 -7.0 -0.000001",
        "-0.5 -12345678.99 99999.0 999999999999.999999",
        "NULL NULL NULL NULL",
    ];
    let sql = concat!(
        "SELECT one, two, whole, free, one = two AS same, typeof(one) AS t1, ",
        "typeof(two) AS t2, typeof(whole) AS t0, typeof(free) AS tf FROM t",
    );
    let types = "'DECIMAL(38,1)' 'DECIMAL(38,2)' 'DECIMAL(38,0)' 'DECIMAL(38,6)'";
    let expected = [
        format!("1.0 1.0 -7.0 -0.000001 true {types}"),
        format!("-0.5 -12345678.99 99999.0 999999999999.999999 false {types}"),
        format!("NULL NULL NULL NULL NULL {types}"),
    ];
    let actual = scales(&input_rows.join(";")).execute(sql);
    assert_eq!(actual, Ok(rows("one two whole free same t1 t2 t0 tf", &expected.join(";"))));
}

#[test]
fn scale_zero_decimals_decode_as_int_only_where_int_is_expected_and_replay() {
    let Db { catalog, tables } = scales("NULL NULL 42.0 NULL");
    let mut session = DuckDbSession::open().expect("DuckDB session must initialize");
    let sql = "SELECT whole FROM t";
    let numeric = session.execute_one(sql, &catalog, &tables);
    assert_eq!(numeric, Ok(rows("whole", "42.0")));
    let int_hint = OutputTypeHints::from_instance(&rows("whole", "42"));
    let hinted = session.execute_one_with_hints(sql, &catalog, &tables, &int_hint);
    assert_eq!(hinted, Ok(rows("whole", "42")));
    let law = unique_law(&["whole"], false);
    let spec = oracle_spec(catalog, Vec::new(), vec![law.clone()]);
    let duplicates = scales("NULL NULL 3.0 NULL; NULL NULL 3.0 NULL").tables;
    let cx = Counterexample {
        parameters: ParameterValues::new(),
        inputs: duplicates,
        output: rows("whole", "3.0; 3.0"),
    };
    let plan = project_columns(scan("t", None), &["whole"]);
    assert_eq!(verify_counterexample(sql, &plan, &spec, &law, &cx), Ok(()));
}

#[test]
fn numerics_outside_duckdb_or_their_typmod_are_rejected() {
    for value in ["NaN", "Infinity", "-Infinity", "0.0000001"] {
        let result = scales(&format!("NULL NULL NULL {value}")).execute("SELECT * FROM t");
        let value = numeric_cell(value);
        assert_eq!(result, Err(OracleError::UnrepresentableInDuckDb { value }));
    }
    let spec = oracle_spec(scales("").catalog, Vec::new(), Vec::new());
    for row in [
        "NULL 1.234 NULL NULL",
        "NULL 100000000.0 NULL NULL",
        "0.05 NULL NULL NULL",
        "NULL NULL 100000.0 NULL",
    ] {
        let result = check_schema_and_axioms(&spec, &scales(row).tables);
        let violated =
            matches!(result, Err(OracleError::NumericTypmodViolated { row_index: 0, .. }));
        assert!(violated, "{row}: {result:?}");
    }
    let stored = scales("-9999.9 99999999.99 -99999.0 0.000001").tables;
    assert_eq!(check_schema_and_axioms(&spec, &stored), Ok(()));
}

#[test]
fn duckdb_sum_over_numeric_ignores_nulls_and_is_null_without_values() {
    let amounts = |data| db(&[("orders", "id int not null, qty int, amount numeric(12,2)", data)]);
    let sql = "SELECT SUM(amount) AS total, SUM(qty) AS qty_total FROM orders";
    let with_nulls = amounts("1 2 10.25; 2 NULL 10.25; 3 -5 NULL; 4 NULL -0.5");
    assert_eq!(with_nulls.execute(sql), Ok(rows("total qty_total", "20.0 -3")));
    // SQL: SUM over zero non-NULL rows returns NULL, for an empty table and an all-NULL column.
    for data in ["", "1 NULL NULL"] {
        assert_eq!(amounts(data).execute(sql), Ok(rows("total qty_total", "NULL NULL")));
    }
}
