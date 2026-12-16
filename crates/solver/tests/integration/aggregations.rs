use sqlws_ir::{BinaryOp, Catalog, CellValue, ColumnRef, JoinKind, RelationalExpression};
use sqlws_laws::Call;

use crate::oracle::{assert_bag_eq, execute_in_duckdb};
use crate::support::assert::{Verifier, assert_smt2_snapshot, law_smt2, verifier};
use crate::support::dsl::{
    agg_count, agg_count_star, agg_sum, aggregate, bin, cell, distinct, eq, filter, fk_axiom, gt,
    input_table, inputs, int_lit, join, not_null_axiom, not_null_law, null_lit, preserves_sum_law,
    project, project_columns, qcol, qref, row, scan, table_rows, tables, ucol, unique_axiom,
    unique_law, uref,
};

const LEFT_JOIN_ORDERS_AMOUNT_SQL: &str = concat!(
    "SELECT o.order_id AS order_id, o.amount AS total_amount ",
    "FROM orders o ",
    "LEFT JOIN payments p ON o.order_id = p.order_id",
);

const INNER_JOIN_ORDERS_CUSTOMERS_AMOUNT_SQL: &str = concat!(
    "SELECT o.order_id AS order_id, o.amount AS total_amount ",
    "FROM orders o ",
    "INNER JOIN customers c ON o.customer_id = c.customer_id",
);

const UNGROUPED_COUNT_DIVERGENCE_SQL: &str = concat!(
    "SELECT NULL AS diff_marker, agg.all_rows AS all_rows, agg.non_null_rows AS non_null_rows ",
    "FROM (SELECT COUNT(*) AS all_rows, COUNT(note) AS non_null_rows FROM orders) AS agg ",
    "WHERE agg.all_rows - agg.non_null_rows > 0",
);

const GROUPED_COUNT_DIVERGENCE_SQL: &str = concat!(
    "SELECT customer_id, COUNT(*) AS all_rows, COUNT(note) AS non_null_rows, NULL AS diff_marker ",
    "FROM orders ",
    "GROUP BY customer_id ",
    "HAVING COUNT(*) > COUNT(note)",
);

const CHAINED_LEFT_JOIN_GROUP_BY_SUM_SQL: &str = concat!(
    "SELECT o.order_id AS order_id, SUM(o.amount) AS total_amount ",
    "FROM orders o ",
    "LEFT JOIN payments p ON o.order_id = p.order_id ",
    "GROUP BY o.order_id",
);

const GROUP_BY_QUALIFIED_SHARED_BARE_NAME_SQL: &str = concat!(
    "SELECT o.id AS order_id, c.id AS customer_id, ",
    "COUNT(*) AS row_count, SUM(o.amount) AS total_amount ",
    "FROM orders o ",
    "LEFT JOIN customers c ON o.customer_id = c.id ",
    "GROUP BY o.id, c.id",
);

fn orders_payments() -> Verifier {
    let catalog = tables(&[
        ("orders", "order_id int not null, amount int not null"),
        ("payments", "payment_id int not null, order_id int not null"),
    ]);
    verifier(catalog, 3)
}

fn orders_left_join_payments() -> RelationalExpression {
    let on = eq(qcol("o", "order_id"), qcol("p", "order_id"));
    join(JoinKind::Left, scan("orders", Some("o")), scan("payments", Some("p")), on)
}

fn amounts_by_order(joined: RelationalExpression) -> RelationalExpression {
    project(
        joined,
        vec![(qcol("o", "order_id"), "order_id"), (qcol("o", "amount"), "total_amount")],
    )
}

fn orders_customers(customer_id_type: &str) -> Verifier {
    let order_columns =
        format!("order_id int not null, customer_id {customer_id_type}, amount int not null");
    verifier(tables(&[("orders", &order_columns), ("customers", "customer_id int not null")]), 3)
}

fn inner_join_orders_customers_amount_plan() -> RelationalExpression {
    let on = eq(qcol("o", "customer_id"), qcol("c", "customer_id"));
    amounts_by_order(join(
        JoinKind::Inner,
        scan("orders", Some("o")),
        scan("customers", Some("c")),
        on,
    ))
}

fn order_amounts() -> Verifier {
    verifier(tables(&[("orders", "order_id int not null, amount int not null")]), 3)
}

fn nullable_key_and_amount_catalog() -> Catalog {
    tables(&[("orders", "order_id int not null, customer_id int, amount int")])
}

fn orders_with_nullable_note() -> Verifier {
    verifier(tables(&[("orders", "order_id int not null, customer_id int, note text")]), 3)
}

fn group_by_nullable_key_sum_plan() -> RelationalExpression {
    aggregate(
        scan("orders", None),
        vec![uref("customer_id")],
        vec![agg_sum(uref("amount"), "total")],
    )
}

fn count_aggregate(group_by: Vec<ColumnRef>) -> RelationalExpression {
    let counts = vec![agg_count_star("all_rows"), agg_count(uref("note"), "non_null_rows")];
    aggregate(scan("orders", None), group_by, counts)
}

fn ungrouped_count_divergence_plan() -> RelationalExpression {
    let diff = bin(BinaryOp::Sub, ucol("all_rows"), ucol("non_null_rows"));
    let filtered = filter(count_aggregate(Vec::new()), gt(diff, int_lit(0)));
    let items = vec![
        (null_lit(), "diff_marker"),
        (ucol("all_rows"), "all_rows"),
        (ucol("non_null_rows"), "non_null_rows"),
    ];
    project(filtered, items)
}

fn grouped_count_divergence_plan() -> RelationalExpression {
    let diverging = gt(ucol("all_rows"), ucol("non_null_rows"));
    let filtered = filter(count_aggregate(vec![uref("customer_id")]), diverging);
    let items = vec![
        (ucol("customer_id"), "customer_id"),
        (ucol("all_rows"), "all_rows"),
        (ucol("non_null_rows"), "non_null_rows"),
        (null_lit(), "diff_marker"),
    ];
    project(filtered, items)
}

fn assert_count_divergence(plan: &RelationalExpression, sql: &str) {
    let law = not_null_law("diff_marker");
    let cx = orders_with_nullable_note().violates(plan, &law, sql);
    let orders = input_table(&cx, "orders");
    assert_eq!(orders.rows.len(), 1);
    assert_eq!(cell(orders, 0, "note"), &CellValue::Null);
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cell(&cx.output, 0, "all_rows"), &CellValue::Int(1));
    assert_eq!(cell(&cx.output, 0, "non_null_rows"), &CellValue::Int(0));

    orders_with_nullable_note().with(vec![not_null_axiom("orders", "note")]).proves(plan, &law);
}

fn amount_sum() -> Call {
    preserves_sum_law("orders", "amount", "total_amount")
}

fn orders_key() -> Call {
    unique_axiom("orders", &["order_id"], false)
}

#[test]
fn left_join_fan_out_breaks_preserves_sum_until_payments_are_unique() {
    let plan = amounts_by_order(orders_left_join_payments());
    let keyed = orders_payments().with(vec![orders_key()]);
    let cx = keyed.violates(&plan, &amount_sum(), LEFT_JOIN_ORDERS_AMOUNT_SQL);
    assert!((1..=2).contains(&input_table(&cx, "orders").rows.len()));
    assert_eq!(input_table(&cx, "payments").rows.len(), 2);

    let both_keys = vec![orders_key(), unique_axiom("payments", &["order_id"], false)];
    orders_payments().with(both_keys).proves(&plan, &amount_sum());
}

#[test]
fn inner_join_preserves_sum_only_with_a_not_null_foreign_key_onto_a_unique_parent() {
    let plan = inner_join_orders_customers_amount_plan();
    let customers_key = unique_axiom("customers", &["customer_id"], false);
    let unkeyed = orders_customers("int not null").with(vec![customers_key.clone()]);
    let cx = unkeyed.violates(&plan, &amount_sum(), INNER_JOIN_ORDERS_CUSTOMERS_AMOUNT_SQL);
    let orders = input_table(&cx, "orders");
    assert_eq!(orders.rows.len(), 1);
    assert!(cx.output.rows.is_empty());
    assert!(matches!(cell(orders, 0, "amount"), CellValue::Int(amount) if *amount != 0));

    let axioms = vec![
        fk_axiom("orders", "customer_id", "customers", "customer_id"),
        not_null_axiom("orders", "customer_id"),
        customers_key,
    ];
    orders_customers("int").with(axioms).proves(&plan, &amount_sum());
}

#[test]
fn distinct_breaks_preserves_sum_but_proves_unique_including_nulls() {
    let amounts = distinct(project(scan("orders", None), vec![(ucol("amount"), "total_amount")]));
    let sql = "SELECT DISTINCT amount AS total_amount FROM orders";
    let cx = order_amounts().violates(&amounts, &amount_sum(), sql);
    assert_eq!(input_table(&cx, "orders").rows.len(), 2);
    assert_eq!(cx.output.rows.len(), 1);

    let order_customers =
        verifier(tables(&[("orders", "order_id int not null, customer_id int")]), 3);
    let customers = distinct(project_columns(scan("orders", None), &["customer_id"]));
    order_customers.proves(&customers, &unique_law(&["customer_id"], false));
}

#[test]
fn ungrouped_sum_on_empty_table_fails_not_null_while_preserving_sum() {
    let totals = vec![agg_sum(uref("amount"), "total"), agg_count_star("cnt")];
    let plan = aggregate(scan("orders", None), Vec::new(), totals);
    let order_amounts = order_amounts();

    let sql = "SELECT SUM(amount) AS total, COUNT(*) AS cnt FROM orders";
    let cx = order_amounts.violates(&plan, &not_null_law("total"), sql);
    assert!(input_table(&cx, "orders").rows.is_empty());
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cell(&cx.output, 0, "total"), &CellValue::Null);
    assert_eq!(cell(&cx.output, 0, "cnt"), &CellValue::Int(0));

    order_amounts.proves(&plan, &not_null_law("cnt"));
    order_amounts.proves(&plan, &preserves_sum_law("orders", "amount", "total"));
}

#[test]
fn count_star_versus_count_nullable_column() {
    let raw_plan = count_aggregate(Vec::new());
    orders_with_nullable_note().proves(&raw_plan, &not_null_law("all_rows"));
    orders_with_nullable_note().proves(&raw_plan, &not_null_law("non_null_rows"));

    assert_count_divergence(&ungrouped_count_divergence_plan(), UNGROUPED_COUNT_DIVERGENCE_SQL);
    assert_count_divergence(&grouped_count_divergence_plan(), GROUPED_COUNT_DIVERGENCE_SQL);
}

#[test]
fn group_by_nullable_key_preserves_null_group_and_sum() {
    let nullable_amounts = verifier(nullable_key_and_amount_catalog(), 3);
    let plan = group_by_nullable_key_sum_plan();
    nullable_amounts.proves(&plan, &unique_law(&["customer_id"], false));
    nullable_amounts.proves(&plan, &preserves_sum_law("orders", "amount", "total"));
    let sql = "SELECT customer_id, SUM(amount) AS total FROM orders GROUP BY customer_id";
    nullable_amounts.violates(&plan, &not_null_law("total"), sql);
}

#[test]
fn chained_left_join_group_by_sum_catches_double_counting() {
    let totals = vec![agg_sum(qref("o", "amount"), "total_amount")];
    let plan = aggregate(orders_left_join_payments(), vec![qref("o", "order_id")], totals);
    let keyed = orders_payments().with(vec![orders_key()]);
    let cx = keyed.violates(&plan, &amount_sum(), CHAINED_LEFT_JOIN_GROUP_BY_SUM_SQL);
    assert_eq!(input_table(&cx, "payments").rows.len(), 2);
}

fn shared_id_orders_customers_catalog() -> Catalog {
    let order_columns = "id int not null, customer_id int, amount int not null";
    tables(&[("orders", order_columns), ("customers", "id int not null")])
}

fn group_by_qualified_shared_bare_name_plan() -> RelationalExpression {
    let on = eq(qcol("o", "customer_id"), qcol("c", "id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o")), scan("customers", Some("c")), on);
    let totals = vec![agg_count_star("row_count"), agg_sum(qref("o", "amount"), "total_amount")];
    let aggregated = aggregate(joined, vec![qref("o", "id"), qref("c", "id")], totals);
    let items = vec![
        (qcol("o", "id"), "order_id"),
        (qcol("c", "id"), "customer_id"),
        (ucol("row_count"), "row_count"),
        (ucol("total_amount"), "total_amount"),
    ];
    project(aggregated, items)
}

#[test]
fn group_by_qualified_shared_bare_name_proves_laws_and_validates_null_key_counterexample() {
    let plan = group_by_qualified_shared_bare_name_plan();
    let customers_key = vec![unique_axiom("customers", &["id"], false)];
    let keyed = verifier(shared_id_orders_customers_catalog(), 3).with(customers_key);
    keyed.proves(&plan, &unique_law(&["order_id", "customer_id"], false));
    keyed.proves(&plan, &amount_sum());

    let sql = GROUP_BY_QUALIFIED_SHARED_BARE_NAME_SQL;
    let cx = keyed.violates(&plan, &not_null_law("customer_id"), sql);
    assert!(
        (0..cx.output.rows.len())
            .any(|idx| cell(&cx.output, idx, "customer_id") == &CellValue::Null)
    );
}

#[test]
fn group_by_qualified_shared_bare_name_duckdb_handles_empty_duplicates_and_null_keys() {
    let cat = shared_id_orders_customers_catalog();
    let output_cols = &["order_id", "customer_id", "row_count", "total_amount"];

    let empty_inputs = inputs([
        ("orders", table_rows(&["id", "customer_id", "amount"], Vec::new())),
        ("customers", table_rows(&["id"], Vec::new())),
    ]);
    let empty_actual =
        execute_in_duckdb(GROUP_BY_QUALIFIED_SHARED_BARE_NAME_SQL, &cat, &empty_inputs)
            .expect("DuckDB must execute empty-input query");
    assert_bag_eq(&table_rows(output_cols, Vec::new()), &empty_actual)
        .expect("empty input must produce empty grouped output");

    let int = CellValue::Int;
    let orders = vec![
        row([int(1), int(10), int(25)]),
        row([int(1), int(10), int(25)]),
        row([int(2), CellValue::Null, int(7)]),
        row([int(2), int(99), int(3)]),
    ];
    let populated_inputs = inputs([
        ("orders", table_rows(&["id", "customer_id", "amount"], orders)),
        ("customers", table_rows(&["id"], vec![row([int(10)])])),
    ]);
    let groups = vec![
        row([int(1), int(10), int(2), int(50)]),
        row([int(2), CellValue::Null, int(2), int(10)]),
    ];
    let actual =
        execute_in_duckdb(GROUP_BY_QUALIFIED_SHARED_BARE_NAME_SQL, &cat, &populated_inputs)
            .expect("DuckDB must execute grouped shared-bare-name query");
    assert_bag_eq(&table_rows(output_cols, groups), &actual)
        .expect("duplicate matched and unmatched NULL-key rows must collapse into single groups");
}

#[test]
fn dump_smt2_grouped_sum_preserves_sum_is_deterministic_and_matches_snapshot() {
    let plan = group_by_nullable_key_sum_plan();
    let law = preserves_sum_law("orders", "amount", "total");
    let test_spec = verifier(nullable_key_and_amount_catalog(), 2).spec(&law);

    let first = law_smt2(&plan, &test_spec, &law, 2).expect("dump_smt2 must succeed");
    let second = law_smt2(&plan, &test_spec, &law, 2).expect("second dump_smt2 must succeed");
    assert_eq!(first, second);
    assert_smt2_snapshot("aggregations__grouped_sum_preserves_sum_bound2", &first);
}
