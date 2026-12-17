use super::*;

#[test]
fn input_checks_judge_axioms_over_nullable_columns() {
    let not_null_k = not_null_axiom("items", "k");
    let nulls_equal = unique_axiom("t", &["a"], false);
    let nulls_distinct = unique_axiom("t", &["a"], true);
    let outside_catalog = not_null_axiom("ghost", "a");
    let ghost = HostError::UnknownTable(TableRef::of(&TableName::public("ghost")));
    let violated = |axiom: Call| Err(OracleError::AxiomViolated { axiom: Box::new(axiom) });
    let cases = [
        (("items", "k int", "7"), &not_null_k, Ok(())),
        (("items", "k int", "NULL"), &not_null_k, violated(not_null_k.clone())),
        (("t", "a int", "1; 1"), &nulls_equal, violated(nulls_equal.clone())),
        // SQL: UNIQUE NULLS DISTINCT lets any number of rows hold NULL in the key.
        (("t", "a int", "NULL; NULL"), &nulls_distinct, Ok(())),
        (("t", "a int", ""), &nulls_equal, Ok(())),
        (("t", "a int", ""), &nulls_distinct, Ok(())),
        (("t", "a int", "1"), &outside_catalog, Err(OracleError::Law(LawError::Host(ghost)))),
    ];
    for (table, axiom, expected) in cases {
        let Db { catalog, tables } = db(&[table]);
        let spec = oracle_spec(catalog, vec![axiom.clone()], vec![]);
        let result = check_schema_and_axioms(&spec, &tables);
        assert_eq!(result, expected, "{axiom:?} over {tables:?}");
    }
}

#[test]
fn input_checks_and_duckdb_reject_misshapen_tables() {
    let orders_catalog = orders("").catalog;
    let spec = oracle_spec(orders_catalog.clone(), vec![], vec![]);
    let orders_table = TableName::public("orders");
    let names = |names: [&str; 2]| names.map(ColumnName::new).to_vec();
    let (expected, actual) = (names(["id", "amount"]), names(["amount", "id"]));
    let reordered = OracleError::ColumnMismatch { table: orders_table.clone(), expected, actual };
    let row_shape = OracleError::RowShapeMismatch { table: orders_table, row_index: 0 };
    let cases = [
        (rows("amount id", ""), reordered),
        (rows("id amount", "1"), row_shape.clone()),
        (rows("id amount", "1 2 3"), row_shape),
    ];
    for (table, expected) in cases {
        let dataset = inputs([("orders", table)]);
        let checked = check_schema_and_axioms(&spec, &dataset);
        assert_eq!(checked, Err(expected.clone()), "{dataset:?}");
        let executed = execute_in_duckdb("SELECT id FROM orders", &orders_catalog, &dataset);
        assert_eq!(executed, Err(expected), "{dataset:?}");
    }
}

#[test]
fn bag_equality_ignores_row_order_but_not_multiplicities_or_columns() {
    let forward = rows("order_id payment_id", "1 10; 1 20");
    let reversed = rows("order_id payment_id", "1 20; 1 10");
    assert_eq!(assert_bag_eq(&reversed, &forward), Ok(()));

    let renamed = OracleError::OutputColumnsMismatch {
        expected: vec![ColumnName::new("order_id")],
        actual: vec![ColumnName::new("id")],
    };
    assert_eq!(assert_bag_eq(&rows("order_id", "1"), &rows("id", "1")), Err(renamed));

    // SQL: tables use bag (multiset) semantics: duplicate rows are preserved without DISTINCT.
    for (expected, actual) in [
        (rows("amount", "50"), rows("amount", "50; 50")),
        (rows("k", "1; 1; 2"), rows("k", "1; 2; 2")),
    ] {
        let result = assert_bag_eq(&expected, &actual);
        assert_eq!(result, Err(OracleError::OutputBagMismatch { expected, actual }));
    }
}

#[test]
fn laws_hold_over_empty_and_all_null_orders() {
    let spec = oracle_spec(orders("").catalog, vec![], vec![]);
    let renaming = project(scan("orders", None), vec![(ucol("amount"), "total")]);
    let sum_law = || preserves_sum_law("orders", "amount", "total");
    let cases = [
        (renaming, sum_law(), "", ""),
        (sum_plan(), sum_law(), "", "NULL"),
        (sum_plan(), not_null_law("total"), "1 NULL", ""),
        (sum_plan(), unique_law(&["total"], false), "1 NULL", ""),
        (sum_plan(), sum_law(), "1 NULL", ""),
    ];
    for (plan, law, data, totals) in cases {
        let dataset = orders(data).tables;
        let output = rows("total", totals);
        let verdict = spec.law_holds(&plan, &law, &dataset, &output);
        assert_eq!(verdict, Ok(true), "{law:?} over {dataset:?} giving {output:?}");
    }
}
