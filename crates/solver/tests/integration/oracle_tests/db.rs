use super::*;

fn assert_batch(db: &mut DuckDbSession, sql: &str, catalog: &Catalog, datasets: &[Dataset]) {
    let actuals = db.execute_batch(sql, catalog, datasets).expect("session batch must succeed");
    assert_eq!(actuals.len(), datasets.len());
    for (dataset, actual) in datasets.iter().zip(actuals.iter()) {
        let expected = execute_in_duckdb(sql, catalog, dataset).expect("oracle must succeed");
        assert_eq!(assert_bag_eq(&expected, actual), Ok(()));
    }
}

#[test]
fn execute_in_duckdb_returns_query_rows_or_rejects_coercions_duplicates_and_unsupported_values() {
    let (first, second) = (i128::from(i64::MAX / 2) + 10, i128::from(i64::MAX / 2) + 20);
    assert!(first + second > i128::from(i64::MAX));
    let ordered_left_join = format!("{LEFT_JOIN_SQL} ORDER BY p.id ASC");
    let huge = orders(&format!("1 {first}; 2 {second}"));
    let coerced = text_in_int_column("orders", "amount", "123");
    let duplicate = OracleError::DuckDb("query returned duplicate output column `a`".into());
    let double = OracleError::UnsupportedDuckDbValue("Double(1.5)".into());
    let cases = [
        (ordered_left_join.as_str(), fan_out(), Ok(rows("order_id payment_id", "1 10; 1 20"))),
        ("SELECT amount AS total FROM orders", orders(""), Ok(rows("total", ""))),
        (SUM_SQL, orders(""), Ok(rows("total", "NULL"))),
        (SUM_SQL, huge, Ok(rows("total", &(first + second).to_string()))),
        ("SELECT amount FROM orders", orders("1 '123'"), Err(coerced)),
        ("SELECT 1 AS a, 2 AS a", orders(""), Err(duplicate)),
        ("SELECT CAST(1.5 AS DOUBLE) AS price", orders(""), Err(double)),
    ];
    for (sql, db, expected) in cases {
        assert_eq!(db.execute(sql), expected, "{sql}");
    }
    let syntax = execute_in_duckdb("SELECT FROM", &orders("").catalog, &BTreeMap::new());
    assert!(matches!(syntax, Err(OracleError::DuckDb(_))), "SELECT FROM: {syntax:?}");
}

#[test]
fn quoted_identifiers_with_embedded_quotes_and_spaces_round_trip() {
    let table_name = r#"order "items" table"#;
    let names = [r#"item "id""#, "unit price", r#"is "active""#, "note text"];
    let plain_defs =
        columns("id int not null, price int not null, active bool not null, note text");
    let quoted = |(def, name): (ColumnDef, &str)| ColumnDef { name: ColumnName::new(name), ..def };
    let schema = TableSchema { columns: plain_defs.into_iter().zip(names).map(quoted).collect() };
    let quoted_catalog = catalog(vec![(TableName::public(table_name), schema)]);
    let cells = rows("id price active note", "1 50 true 'paid'; 1 75 false NULL").rows;
    let items = table_rows(&names, cells);
    let input_tables = inputs([(table_name, items.clone())]);
    let sql = concat!(
        r#"SELECT "item ""id""", "unit price", "is ""active""", "note text" "#,
        r#"FROM "order ""items"" table" "#,
        r#"ORDER BY "unit price" ASC"#,
    );
    assert_eq!(execute_in_duckdb(sql, &quoted_catalog, &input_tables), Ok(items.clone()));

    let law = unique_law(&[names[0]], false);
    let verification_spec = oracle_spec(quoted_catalog, vec![], vec![law.clone()]);
    let cx =
        Counterexample { parameters: ParameterValues::new(), inputs: input_tables, output: items };
    let plan = project_columns(scan(table_name, None), &names);
    assert_eq!(verify_counterexample(sql, &plan, &verification_spec, &law, &cx), Ok(()));
}

#[test]
fn duckdb_session_reuse_matches_fresh_runs_and_survives_failed_loads() {
    let mut session = DuckDbSession::open().expect("session must open");
    let dataset = |orders: &str, payments: &str| orders_and_payments(orders, payments).tables;
    let Db { catalog: cat, tables: empty } = orders_and_payments("", "");
    let (high, low_no_pay) = (dataset("2 20", "20 2"), dataset("1 10", ""));
    let batch = [empty.clone(), high, low_no_pay.clone(), dataset("1 10", "10 1")];
    assert_batch(&mut session, LEFT_JOIN_SQL, &cat, &batch);
    assert_batch(&mut session, LEFT_JOIN_SQL, &cat, &[empty.clone(), low_no_pay]);

    let rejected = session.execute_batch(LEFT_JOIN_SQL, &cat, &[orders("1 10; 3 'bad'").tables]);
    assert_eq!(rejected, Err(text_in_int_column("orders", "amount", "bad")));
    assert_batch(&mut session, LEFT_JOIN_SQL, &cat, &[empty]);

    let smaller = orders("1 10");
    let orders_sql = "SELECT id, amount FROM orders";
    let datasets = [smaller.tables, orders("").tables];
    assert_batch(&mut session, orders_sql, &smaller.catalog, &datasets);

    let sql = "SELECT id, amount FROM orders ORDER BY id ASC";
    let payments_sql = "SELECT id, order_id FROM payments ORDER BY id ASC";
    let initial = orders_and_payments("1 10; 2 20", "100 1").tables;
    let loaded = |table: &str| Ok(initial[&table_name(table)].clone());
    assert_eq!(session.execute_one(sql, &cat, &initial), loaded("orders"));

    let invalid_second_table_row = orders_and_payments("9 90", "200 9; 201 'bad_fk'").tables;
    let rejected = session.execute_one(sql, &cat, &invalid_second_table_row);
    assert_eq!(rejected, Err(text_in_int_column("payments", "order_id", "bad_fk")));
    assert_eq!(session.query_current(sql), loaded("orders"));
    assert_eq!(session.query_current(payments_sql), loaded("payments"));

    let recovered = orders_and_payments("3 30", "").tables;
    assert_eq!(session.execute_one(sql, &cat, &recovered), Ok(rows("id amount", "3 30")));
    assert_eq!(session.query_current(payments_sql), Ok(rows("id order_id", "")));
}
