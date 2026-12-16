use std::collections::BTreeMap;

use Verdict::{BadInputs, LawHolds, Replays, WrongOutput};

use super::*;
use crate::oracle::{check_schema_and_axioms, verify_counterexample};

struct Query {
    sql: String,
    plan: RelationalExpression,
}

enum Verdict {
    Replays,
    LawHolds,
    WrongOutput(OracleError),
    BadInputs(OracleError),
}

struct Replay {
    name: &'static str,
    query: Query,
    schema: (Catalog, Vec<Call>),
    cx: Counterexample,
}

fn replay(name: &'static str, query: Query, schema: (Catalog, Vec<Call>)) -> Replay {
    let cx = Counterexample { inputs: BTreeMap::new(), output: table_rows(&[], Vec::new()) };
    Replay { name, query, schema, cx }
}

impl Replay {
    fn inputs(mut self, inputs: Inputs) -> Self {
        self.cx.inputs = inputs;
        self
    }

    fn output(mut self, output: TableInstance) -> Self {
        self.cx.output = output;
        self
    }

    fn check(&self, law: &Call, verdict: Verdict) -> &Self {
        let (catalog, axioms) = self.schema.clone();
        let spec = oracle_spec(catalog, axioms, vec![law.clone()]);
        let (input_check, replayed) = match verdict {
            Replays => (Ok(()), Ok(())),
            LawHolds => (Ok(()), Err(OracleError::LawNotViolated { law: Box::new(law.clone()) })),
            WrongOutput(err) => (Ok(()), Err(err)),
            BadInputs(err) => (Err(err.clone()), Err(err)),
        };
        let checked = check_schema_and_axioms(&spec, &self.cx.inputs);
        assert_eq!(checked, input_check, "{}: input check under {law:?}", self.name);
        let result = verify_counterexample(&self.query.sql, &self.query.plan, &spec, law, &self.cx);
        assert_eq!(result, replayed, "{}: replay under {law:?}", self.name);
        self
    }
}

fn selecting(table: &str, columns: &[&str]) -> Query {
    Query {
        sql: format!("SELECT {} FROM {table}", columns.join(", ")),
        plan: select(table, columns),
    }
}

fn left_join(sql: &str) -> Query {
    Query { sql: sql.to_owned(), plan: left_join_plan() }
}

fn orders_payments() -> (Catalog, Vec<Call>) {
    (orders_payments_catalog(), orders_payments_axioms())
}

fn orders_only() -> (Catalog, Vec<Call>) {
    (orders_only_catalog(), Vec::new())
}

fn one_table(name: &str, ddl: &str) -> (Catalog, Vec<Call>) {
    (tables(&[(name, ddl)]), Vec::new())
}

fn axiom_violated(axiom: Call) -> Verdict {
    BadInputs(OracleError::AxiomViolated { axiom: Box::new(axiom) })
}

#[test]
fn left_join_counterexamples_replay_only_when_they_break_the_law() {
    let order_ids = || unique_law(&["order_id"], false);
    let fan_out =
        |payments: [i128; 2]| tbl(["order_id", "payment_id"], payments.map(|id| [int(1), int(id)]));
    replay("a LEFT JOIN fan-out repeats an order id", left_join(LEFT_JOIN_SQL), orders_payments())
        .inputs(fan_out_inputs())
        .output(fan_out([10, 20]))
        .check(&order_ids(), Replays);
    let ordered = format!("{LEFT_JOIN_SQL} ORDER BY p.id ASC");
    replay("the output row order is ignored", left_join(&ordered), orders_payments())
        .inputs(fan_out_inputs())
        .output(fan_out([20, 10]))
        .check(&order_ids(), Replays);
    replay("distinct order ids satisfy the law", left_join(LEFT_JOIN_SQL), orders_payments())
        .inputs(orders_and_payments([[int(1), int(100)], [int(2), int(200)]], [[int(10), int(1)]]))
        .output(tbl(["order_id", "payment_id"], [[int(1), int(10)], [int(2), NULL]]))
        .check(&order_ids(), LawHolds);
    // LEFT JOIN emits one row with NULL-padded right columns when no right-hand row satisfies ON.
    replay("an unmatched order has a NULL payment", left_join(LEFT_JOIN_SQL), orders_payments())
        .inputs(orders_and_payments([[int(1), int(100)]], []))
        .output(tbl(["order_id", "payment_id"], [[int(1), NULL]]))
        .check(&not_null_law("payment_id"), Replays);
}

#[test]
fn sum_counterexamples_replay_over_fan_outs_empty_and_omitted_tables() {
    let fan_out_total = Query {
        sql: LEFT_JOIN_SQL.replace("p.id AS payment_id", "o.amount AS total"),
        plan: orders_left_join_payments(vec![
            (qcol("o", "id"), "order_id"),
            (qcol("o", "amount"), "total"),
        ]),
    };
    let summing = || Query { sql: SUM_SQL.to_owned(), plan: sum_plan() };
    let sum_law = || preserves_sum_law("orders", "amount", "total");
    replay("a LEFT JOIN fan-out counts an amount twice", fan_out_total, orders_payments())
        .inputs(fan_out_inputs())
        .output(tbl(["order_id", "total"], [[int(1), int(100)], [int(1), int(100)]]))
        .check(&sum_law(), Replays);
    // SQL SUM over zero non-NULL rows returns NULL, whereas COUNT returns 0.
    replay("SUM over an empty table is NULL", summing(), orders_only())
        .inputs(orders([]))
        .output(tbl(["total"], [[NULL]]))
        .check(&not_null_law("total"), Replays);
    replay("SUM over an omitted table is NULL", summing(), orders_only())
        .output(tbl(["total"], [[NULL]]))
        .check(&not_null_law("total"), Replays)
        .check(&sum_law(), LawHolds);
}

#[test]
fn nullable_columns_replay_by_nulls_distinct_and_not_null() {
    let null_keys = || tbl(["k"], [[NULL], [NULL]]);
    let null_pairs = || tbl(["a", "b"], [[NULL, int(1)], [NULL, int(1)]]);
    let ones = || tbl(["a"], [[int(1)], [int(1)]]);
    // SQL UNIQUE NULLS NOT DISTINCT treats two NULL keys as duplicates; NULLS DISTINCT does not.
    replay("two NULL keys", selecting("items", &["k"]), one_table("items", "k int"))
        .inputs(inputs([("items", null_keys())]))
        .output(null_keys())
        .check(&unique_law(&["k"], false), Replays)
        .check(&unique_law(&["k"], true), LawHolds);
    // Under SQL NULLS DISTINCT, any NULL in a composite key makes that tuple distinct.
    let pairs = one_table("pairs", "a int, b int not null");
    replay("two composite keys holding a NULL", selecting("pairs", &["a", "b"]), pairs)
        .inputs(inputs([("pairs", null_pairs())]))
        .output(null_pairs())
        .check(&unique_law(&["a", "b"], false), Replays)
        .check(&unique_law(&["a", "b"], true), LawHolds);
    replay("non-NULL values under a NOT NULL law", selecting("t", &["a"]), one_table("t", "a int"))
        .inputs(inputs([("t", ones())]))
        .output(ones())
        .check(&not_null_law("a"), LawHolds);
}

#[test]
fn axioms_judge_the_counterexample_inputs() {
    let unique_id = || unique_axiom("orders", &["id"], false);
    let fk = || fk_axiom("payments", "order_id", "orders", "id");
    let fk_tables =
        tables(&[("orders", "id int not null"), ("payments", "id int not null, order_id int")]);
    let nullable_fk = || (fk_tables.clone(), vec![fk()]);
    let payments = |order_id: CellValue| {
        inputs([
            ("orders", tbl(["id"], [[int(1)]])),
            ("payments", tbl(["id", "order_id"], [[int(10), order_id]])),
        ])
    };
    let unique_ids = (orders_only_catalog(), vec![unique_id()]);
    replay("inputs that break a unique axiom", selecting("orders", &["id"]), unique_ids)
        .inputs(orders([[int(1), int(10)], [int(1), int(20)]]))
        .output(tbl(["id"], [[int(1)], [int(1)]]))
        .check(&unique_law(&["id"], false), axiom_violated(unique_id()));
    // SQL foreign keys are satisfied when the child column is NULL.
    replay("a NULL foreign key child", selecting("payments", &["order_id"]), nullable_fk())
        .inputs(payments(NULL))
        .output(tbl(["order_id"], [[NULL]]))
        .check(&not_null_law("order_id"), Replays);
    replay("a dangling foreign key child", selecting("payments", &["order_id"]), nullable_fk())
        .inputs(payments(int(99)))
        .output(tbl(["order_id"], [[int(99)]]))
        .check(&not_null_law("order_id"), axiom_violated(fk()));
}

#[test]
fn inputs_outside_the_schema_are_rejected_before_replay() {
    let (orders_table, amount) = (TableName::public("orders"), ColumnName::new("amount"));
    let null_amount =
        OracleError::SchemaNotNullViolated { table: orders_table, column: amount, row_index: 1 };
    replay("a NULL in a NOT NULL column", selecting("orders", &["amount"]), orders_only())
        .inputs(orders([[int(1), int(10)], [int(2), NULL]]))
        .output(tbl(["amount"], [[int(10)], [NULL]]))
        .check(&not_null_law("amount"), BadInputs(null_amount));
    let unknown = OracleError::UnknownInputTable(TableName::public("ghost"));
    replay("a table outside the catalog", selecting("orders", &["id"]), orders_only())
        .inputs(inputs([
            ("orders", tbl(["id", "amount"], [[int(1), int(10)]])),
            ("ghost", tbl(["id"], [[int(1)]])),
        ]))
        .output(tbl(["id"], [[int(1)]]))
        .check(&not_null_law("id"), BadInputs(unknown));
    replay("a cell of the wrong type", selecting("orders", &["amount"]), orders_only())
        .inputs(orders([[int(1), text_cell("abc")]]))
        .output(tbl(["amount"], [[text_cell("abc")]]))
        .check(&not_null_law("amount"), BadInputs(text_in_int_column("orders", "amount", "abc")));
}

#[test]
fn outputs_that_duckdb_does_not_return_are_rejected() {
    let missing_duplicate = OracleError::OutputBagMismatch {
        expected: tbl(["amount"], [[int(50)]]),
        actual: tbl(["amount"], [[int(50)], [int(50)]]),
    };
    let renamed = OracleError::OutputColumnsMismatch {
        expected: vec![ColumnName::new("order_id")],
        actual: vec![ColumnName::new("id")],
    };
    // SQL tables use bag (multiset) semantics: duplicate rows are preserved without DISTINCT.
    replay("an output missing a duplicate row", selecting("orders", &["amount"]), orders_only())
        .inputs(orders([[int(1), int(50)], [int(2), int(50)]]))
        .output(tbl(["amount"], [[int(50)]]))
        .check(&unique_law(&["amount"], false), WrongOutput(missing_duplicate));
    replay("an output with other column names", selecting("orders", &["id"]), orders_only())
        .inputs(orders([[int(1), int(10)]]))
        .output(tbl(["order_id"], [[int(1)]]))
        .check(&unique_law(&["id"], false), WrongOutput(renamed));
}
