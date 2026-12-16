use std::collections::BTreeMap;

use sqlws_ir::{
    Catalog, ColumnDef, ColumnName, Counterexample, RelationalExpression, SqlType, TableInstance,
    TableName,
};
use sqlws_laws::Call;

use super::{
    Inputs, LEFT_JOIN_SQL, NULL, SUM_SQL, fan_out_inputs, int, left_join_plan, oracle_spec, orders,
    orders_and_payments, orders_left_join_payments, orders_only_catalog, orders_payments_axioms,
    orders_payments_catalog, select, sum_plan, tbl, text,
};
use crate::oracle::{OracleError, check_schema_and_axioms, verify_counterexample};
use crate::support::dsl::{
    catalog, fk_axiom, inputs, not_null_col, not_null_law, null_col, preserves_sum_law, proj_item,
    qcol, table_schema, unique_axiom, unique_law,
};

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
    inputs: Inputs,
    output: TableInstance,
    verdicts: Vec<(Call, Verdict)>,
}

impl Replay {
    fn check(self) {
        let Self { name, query, schema: (catalog, axioms), inputs, output, verdicts } = self;
        for (law, verdict) in verdicts {
            let spec = oracle_spec(catalog.clone(), axioms.clone(), vec![law.clone()]);
            let (input_check, replayed) = match verdict {
                Verdict::Replays => (Ok(()), Ok(())),
                Verdict::LawHolds => {
                    (Ok(()), Err(OracleError::LawNotViolated { law: Box::new(law.clone()) }))
                }
                Verdict::WrongOutput(err) => (Ok(()), Err(err)),
                Verdict::BadInputs(err) => (Err(err.clone()), Err(err)),
            };
            let checked = check_schema_and_axioms(&spec, &inputs);
            assert_eq!(checked, input_check, "{name}: input check under {law:?}");
            let cx = Counterexample { inputs: inputs.clone(), output: output.clone() };
            let result = verify_counterexample(&query.sql, &query.plan, &spec, &law, &cx);
            assert_eq!(result, replayed, "{name}: replay under {law:?}");
        }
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

fn one_table(name: &str, columns: Vec<ColumnDef>) -> (Catalog, Vec<Call>) {
    (catalog(vec![table_schema(name, columns)]), Vec::new())
}

fn nullable_fk(axioms: Vec<Call>) -> (Catalog, Vec<Call>) {
    let payments = vec![not_null_col("id", SqlType::Int), null_col("order_id", SqlType::Int)];
    let orders = vec![not_null_col("id", SqlType::Int)];
    (catalog(vec![table_schema("orders", orders), table_schema("payments", payments)]), axioms)
}

fn axiom_violated(axiom: Call) -> Verdict {
    Verdict::BadInputs(OracleError::AxiomViolated { axiom: Box::new(axiom) })
}

#[test]
fn left_join_counterexamples_replay_only_when_they_break_the_law() {
    let cases = [
        Replay {
            name: "a LEFT JOIN fan-out repeats an order id",
            query: left_join(LEFT_JOIN_SQL),
            schema: orders_payments(),
            inputs: fan_out_inputs(),
            output: tbl(["order_id", "payment_id"], [[int(1), int(10)], [int(1), int(20)]]),
            verdicts: vec![(unique_law(&["order_id"], false), Verdict::Replays)],
        },
        Replay {
            name: "the output row order is ignored",
            query: left_join(&format!("{LEFT_JOIN_SQL} ORDER BY p.id ASC")),
            schema: orders_payments(),
            inputs: fan_out_inputs(),
            output: tbl(["order_id", "payment_id"], [[int(1), int(20)], [int(1), int(10)]]),
            verdicts: vec![(unique_law(&["order_id"], false), Verdict::Replays)],
        },
        Replay {
            name: "distinct order ids satisfy the law",
            query: left_join(LEFT_JOIN_SQL),
            schema: orders_payments(),
            inputs: orders_and_payments(
                [[int(1), int(100)], [int(2), int(200)]],
                [[int(10), int(1)]],
            ),
            output: tbl(["order_id", "payment_id"], [[int(1), int(10)], [int(2), NULL]]),
            verdicts: vec![(unique_law(&["order_id"], false), Verdict::LawHolds)],
        },
        // LEFT JOIN emits one row with NULL-padded right columns when no right-hand row satisfies ON.
        Replay {
            name: "an unmatched order gets a NULL payment id",
            query: left_join(LEFT_JOIN_SQL),
            schema: orders_payments(),
            inputs: orders_and_payments([[int(1), int(100)]], []),
            output: tbl(["order_id", "payment_id"], [[int(1), NULL]]),
            verdicts: vec![(not_null_law("payment_id"), Verdict::Replays)],
        },
    ];
    cases.into_iter().for_each(Replay::check);
}

#[test]
fn sum_counterexamples_replay_over_fan_outs_empty_and_omitted_tables() {
    let fan_out_total = Query {
        sql: String::from(concat!(
            "SELECT o.id AS order_id, o.amount AS total ",
            "FROM orders o ",
            "LEFT JOIN payments p ON p.order_id = o.id",
        )),
        plan: orders_left_join_payments(vec![
            proj_item(qcol("o", "id"), "order_id"),
            proj_item(qcol("o", "amount"), "total"),
        ]),
    };
    let summing = || Query { sql: SUM_SQL.to_owned(), plan: sum_plan() };
    let sum_law = || preserves_sum_law("orders", "amount", "total");
    let cases = [
        Replay {
            name: "a LEFT JOIN fan-out counts an amount twice",
            query: fan_out_total,
            schema: orders_payments(),
            inputs: fan_out_inputs(),
            output: tbl(["order_id", "total"], [[int(1), int(100)], [int(1), int(100)]]),
            verdicts: vec![(sum_law(), Verdict::Replays)],
        },
        // SQL SUM over zero non-NULL rows returns NULL, whereas COUNT returns 0.
        Replay {
            name: "SUM over an empty table is NULL",
            query: summing(),
            schema: orders_only(),
            inputs: orders([]),
            output: tbl(["total"], [[NULL]]),
            verdicts: vec![(not_null_law("total"), Verdict::Replays)],
        },
        Replay {
            name: "SUM over an omitted table is NULL",
            query: summing(),
            schema: orders_only(),
            inputs: BTreeMap::new(),
            output: tbl(["total"], [[NULL]]),
            verdicts: vec![
                (not_null_law("total"), Verdict::Replays),
                (sum_law(), Verdict::LawHolds),
            ],
        },
    ];
    cases.into_iter().for_each(Replay::check);
}

#[test]
fn nullable_columns_replay_by_nulls_distinct_and_not_null() {
    let null_keys = || tbl(["k"], [[NULL], [NULL]]);
    let null_pairs = || tbl(["a", "b"], [[NULL, int(1)], [NULL, int(1)]]);
    let ones = || tbl(["a"], [[int(1)], [int(1)]]);
    let cases = [
        // SQL UNIQUE NULLS NOT DISTINCT treats two NULL keys as duplicates; NULLS DISTINCT does not.
        Replay {
            name: "two NULL keys",
            query: selecting("items", &["k"]),
            schema: one_table("items", vec![null_col("k", SqlType::Int)]),
            inputs: inputs([("items", null_keys())]),
            output: null_keys(),
            verdicts: vec![
                (unique_law(&["k"], false), Verdict::Replays),
                (unique_law(&["k"], true), Verdict::LawHolds),
            ],
        },
        // Under SQL NULLS DISTINCT, any NULL in a composite key makes that tuple distinct.
        Replay {
            name: "two composite keys holding a NULL",
            query: selecting("pairs", &["a", "b"]),
            schema: one_table(
                "pairs",
                vec![null_col("a", SqlType::Int), not_null_col("b", SqlType::Int)],
            ),
            inputs: inputs([("pairs", null_pairs())]),
            output: null_pairs(),
            verdicts: vec![
                (unique_law(&["a", "b"], false), Verdict::Replays),
                (unique_law(&["a", "b"], true), Verdict::LawHolds),
            ],
        },
        Replay {
            name: "non-NULL values under a NOT NULL law",
            query: selecting("t", &["a"]),
            schema: one_table("t", vec![null_col("a", SqlType::Int)]),
            inputs: inputs([("t", ones())]),
            output: ones(),
            verdicts: vec![(not_null_law("a"), Verdict::LawHolds)],
        },
    ];
    cases.into_iter().for_each(Replay::check);
}

#[test]
fn axioms_judge_the_counterexample_inputs() {
    let unique_id = || unique_axiom("orders", &["id"], false);
    let fk = || fk_axiom("payments", "order_id", "orders", "id");
    let cases = [
        Replay {
            name: "inputs that break a unique axiom",
            query: selecting("orders", &["id"]),
            schema: (orders_only_catalog(), vec![unique_id()]),
            inputs: orders([[int(1), int(10)], [int(1), int(20)]]),
            output: tbl(["id"], [[int(1)], [int(1)]]),
            verdicts: vec![(unique_law(&["id"], false), axiom_violated(unique_id()))],
        },
        // SQL foreign keys are satisfied when the child column is NULL.
        Replay {
            name: "a NULL foreign key child",
            query: selecting("payments", &["order_id"]),
            schema: nullable_fk(vec![fk()]),
            inputs: inputs([
                ("orders", tbl(["id"], [[int(1)]])),
                ("payments", tbl(["id", "order_id"], [[int(10), NULL]])),
            ]),
            output: tbl(["order_id"], [[NULL]]),
            verdicts: vec![(not_null_law("order_id"), Verdict::Replays)],
        },
        Replay {
            name: "a dangling foreign key child",
            query: selecting("payments", &["order_id"]),
            schema: nullable_fk(vec![fk()]),
            inputs: inputs([
                ("orders", tbl(["id"], [[int(1)]])),
                ("payments", tbl(["id", "order_id"], [[int(10), int(99)]])),
            ]),
            output: tbl(["order_id"], [[int(99)]]),
            verdicts: vec![(not_null_law("order_id"), axiom_violated(fk()))],
        },
    ];
    cases.into_iter().for_each(Replay::check);
}

#[test]
fn inputs_outside_the_schema_are_rejected_before_replay() {
    let (orders_table, amount) = (TableName::public("orders"), ColumnName::new("amount"));
    let null_amount = OracleError::SchemaNotNullViolated {
        table: orders_table.clone(),
        column: amount.clone(),
        row_index: 1,
    };
    let ghost = OracleError::UnknownInputTable(TableName::public("ghost"));
    let text_amount = OracleError::CellTypeMismatch {
        table: orders_table,
        column: amount,
        expected: SqlType::Int,
        actual: text("abc"),
    };
    let cases = [
        Replay {
            name: "a NULL in a NOT NULL column",
            query: selecting("orders", &["amount"]),
            schema: orders_only(),
            inputs: orders([[int(1), int(10)], [int(2), NULL]]),
            output: tbl(["amount"], [[int(10)], [NULL]]),
            verdicts: vec![(not_null_law("amount"), Verdict::BadInputs(null_amount))],
        },
        Replay {
            name: "a table outside the catalog",
            query: selecting("orders", &["id"]),
            schema: orders_only(),
            inputs: inputs([
                ("orders", tbl(["id", "amount"], [[int(1), int(10)]])),
                ("ghost", tbl(["id"], [[int(1)]])),
            ]),
            output: tbl(["id"], [[int(1)]]),
            verdicts: vec![(not_null_law("id"), Verdict::BadInputs(ghost))],
        },
        Replay {
            name: "a cell of the wrong type",
            query: selecting("orders", &["amount"]),
            schema: orders_only(),
            inputs: orders([[int(1), text("abc")]]),
            output: tbl(["amount"], [[text("abc")]]),
            verdicts: vec![(not_null_law("amount"), Verdict::BadInputs(text_amount))],
        },
    ];
    cases.into_iter().for_each(Replay::check);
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
    let cases = [
        // SQL tables use bag (multiset) semantics: duplicate rows are preserved without DISTINCT.
        Replay {
            name: "an output missing a duplicate row",
            query: selecting("orders", &["amount"]),
            schema: orders_only(),
            inputs: orders([[int(1), int(50)], [int(2), int(50)]]),
            output: tbl(["amount"], [[int(50)]]),
            verdicts: vec![(
                unique_law(&["amount"], false),
                Verdict::WrongOutput(missing_duplicate),
            )],
        },
        Replay {
            name: "an output with other column names",
            query: selecting("orders", &["id"]),
            schema: orders_only(),
            inputs: orders([[int(1), int(10)]]),
            output: tbl(["order_id"], [[int(1)]]),
            verdicts: vec![(unique_law(&["id"], false), Verdict::WrongOutput(renamed))],
        },
    ];
    cases.into_iter().for_each(Replay::check);
}
