use Verdict::{BadInputs, LawHolds, Replays, WrongOutput};

use super::*;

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
    catalog: Catalog,
    axioms: Vec<Call>,
    cx: Counterexample,
}

fn replay(name: &'static str, query: Query, db: Db, axioms: Vec<Call>) -> Replay {
    let cx = Counterexample {
        parameters: ParameterValues::new(),
        inputs: db.tables,
        output: table_rows(&[], Vec::new()),
    };
    Replay { name, query, catalog: db.catalog, axioms, cx }
}

impl Replay {
    fn output(mut self, columns: &str, data: &str) -> Self {
        self.cx.output = rows(columns, data);
        self
    }

    fn check(&self, law: &Call, verdict: Verdict) -> &Self {
        let spec = oracle_spec(self.catalog.clone(), self.axioms.clone(), vec![law.clone()]);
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
    let sql = format!("SELECT {} FROM {table}", columns.join(", "));
    Query { sql, plan: project_columns(scan(table, None), columns) }
}

fn selecting_all(name: &'static str, (table, ddl, data): (&str, &str, &str)) -> Replay {
    let definitions = columns(ddl);
    let names: Vec<&str> = definitions.iter().map(|column| column.name.as_str()).collect();
    replay(name, selecting(table, &names), db(&[(table, ddl, data)]), Vec::new())
        .output(&names.join(" "), data)
}

fn left_join_plan(second: ScalarExpression, alias: &str) -> RelationalExpression {
    let on = eq(qcol("p", "order_id"), qcol("o", "id"));
    let joined = join(JoinKind::Left, scan("orders", Some("o")), scan("payments", Some("p")), on);
    project(joined, vec![(qcol("o", "id"), "order_id"), (second, alias)])
}

fn left_join(sql: &str) -> Query {
    Query { sql: sql.to_owned(), plan: left_join_plan(qcol("p", "id"), "payment_id") }
}

fn order_payment_keys() -> Vec<Call> {
    let unique_id = |table| unique_axiom(table, &["id"], false);
    let fk = fk_axiom("payments", "order_id", "orders", "id");
    vec![unique_id("orders"), unique_id("payments"), fk]
}

#[test]
fn left_join_counterexamples_replay_only_when_they_break_the_law() {
    let order_ids = || unique_law(&["order_id"], false);
    let joined = || left_join(LEFT_JOIN_SQL);
    replay("a LEFT JOIN fan-out repeats an order id", joined(), fan_out(), order_payment_keys())
        .output("order_id payment_id", "1 10; 1 20")
        .check(&order_ids(), Replays);
    let ordered = format!("{LEFT_JOIN_SQL} ORDER BY p.id ASC");
    replay("the output row order is ignored", left_join(&ordered), fan_out(), order_payment_keys())
        .output("order_id payment_id", "1 20; 1 10")
        .check(&order_ids(), Replays);
    let distinct_ids = orders_and_payments("1 100; 2 200", "10 1");
    replay("distinct order ids satisfy the law", joined(), distinct_ids, order_payment_keys())
        .output("order_id payment_id", "1 10; 2 NULL")
        .check(&order_ids(), LawHolds);
    // SQL: LEFT JOIN emits one row with NULL-padded right columns when no right-hand row satisfies ON.
    let unpaid = orders_and_payments("1 100", "");
    replay("an unmatched order has a NULL payment", joined(), unpaid, order_payment_keys())
        .output("order_id payment_id", "1 NULL")
        .check(&not_null_law("payment_id"), Replays);
}

#[test]
fn sum_counterexamples_replay_over_fan_outs_empty_and_omitted_tables() {
    let fan_out_total = Query {
        sql: LEFT_JOIN_SQL.replace("p.id AS payment_id", "o.amount AS total"),
        plan: left_join_plan(qcol("o", "amount"), "total"),
    };
    let summing = || Query { sql: SUM_SQL.to_owned(), plan: sum_plan() };
    let sum_law = || preserves_sum_law("orders", "amount", "total");
    replay("a fan-out counts an amount twice", fan_out_total, fan_out(), order_payment_keys())
        .output("order_id total", "1 100; 1 100")
        .check(&sum_law(), Replays);
    // SQL: SUM over zero non-NULL rows returns NULL, whereas COUNT returns 0.
    replay("SUM over an empty table is NULL", summing(), orders(""), Vec::new())
        .output("total", "NULL")
        .check(&not_null_law("total"), Replays);
    let omitted = Db { tables: Dataset::new(), ..orders("") };
    replay("SUM over an omitted table is NULL", summing(), omitted, Vec::new())
        .output("total", "NULL")
        .check(&not_null_law("total"), Replays)
        .check(&sum_law(), LawHolds);
}

#[test]
fn nullable_columns_replay_by_nulls_distinct_and_not_null() {
    // SQL: UNIQUE NULLS NOT DISTINCT treats two NULL keys as duplicates; NULLS DISTINCT does not.
    selecting_all("two NULL keys", ("items", "k int", "NULL; NULL"))
        .check(&unique_law(&["k"], false), Replays)
        .check(&unique_law(&["k"], true), LawHolds);
    // SQL: under NULLS DISTINCT, any NULL in a composite key makes that tuple distinct.
    let null_pairs = ("pairs", "a int, b int not null", "NULL 1; NULL 1");
    selecting_all("two composite keys with a NULL", null_pairs)
        .check(&unique_law(&["a", "b"], false), Replays)
        .check(&unique_law(&["a", "b"], true), LawHolds);
    selecting_all("non-NULL values under a NOT NULL law", ("t", "a int", "1; 1"))
        .check(&not_null_law("a"), LawHolds);
}

#[test]
fn axioms_judge_the_counterexample_inputs() {
    let unique_id = || unique_axiom("orders", &["id"], false);
    let fk = || fk_axiom("payments", "order_id", "orders", "id");
    let payments = |data: &str| {
        let child = ("payments", "id int not null, order_id int", data);
        db(&[("orders", "id int not null", "1"), child])
    };
    let violated = |axiom: Call| BadInputs(OracleError::AxiomViolated { axiom: Box::new(axiom) });
    let child_keys = || selecting("payments", &["order_id"]);
    let ids = selecting("orders", &["id"]);
    replay("inputs that break a unique axiom", ids, orders("1 10; 1 20"), vec![unique_id()])
        .output("id", "1; 1")
        .check(&unique_law(&["id"], false), violated(unique_id()));
    // SQL: foreign keys are satisfied when the child column is NULL.
    replay("a NULL foreign key child", child_keys(), payments("10 NULL"), vec![fk()])
        .output("order_id", "NULL")
        .check(&not_null_law("order_id"), Replays);
    replay("a dangling foreign key child", child_keys(), payments("10 99"), vec![fk()])
        .output("order_id", "99")
        .check(&not_null_law("order_id"), violated(fk()));
}

#[test]
fn inputs_outside_the_schema_and_outputs_that_duckdb_does_not_return_are_rejected() {
    let (orders_table, amount) = (TableName::public("orders"), ColumnName::new("amount"));
    let null_amount =
        OracleError::SchemaNotNullViolated { table: orders_table, column: amount, row_index: 1 };
    let amounts = || selecting("orders", &["amount"]);
    let ids = || selecting("orders", &["id"]);
    replay("a NULL in a NOT NULL column", amounts(), orders("1 10; 2 NULL"), Vec::new())
        .output("amount", "10; NULL")
        .check(&not_null_law("amount"), BadInputs(null_amount));
    let mut ghost = orders("1 10");
    ghost.tables.insert(TableName::public("ghost"), rows("id", "1"));
    let unknown = OracleError::UnknownInputTable(TableName::public("ghost"));
    replay("a table outside the catalog", ids(), ghost, Vec::new())
        .output("id", "1")
        .check(&not_null_law("id"), BadInputs(unknown));
    replay("a cell of the wrong type", amounts(), orders("1 'abc'"), Vec::new())
        .output("amount", "'abc'")
        .check(&not_null_law("amount"), BadInputs(text_in_int_column("orders", "amount", "abc")));
    let (expected, actual) = (rows("amount", "50"), rows("amount", "50; 50"));
    let missing_duplicate = OracleError::OutputBagMismatch { expected, actual };
    // SQL: tables use bag (multiset) semantics: duplicate rows are preserved without DISTINCT.
    replay("an output missing a duplicate row", amounts(), orders("1 50; 2 50"), Vec::new())
        .output("amount", "50")
        .check(&unique_law(&["amount"], false), WrongOutput(missing_duplicate));
    let (expected, actual) = (vec![ColumnName::new("order_id")], vec![ColumnName::new("id")]);
    let renamed = OracleError::OutputColumnsMismatch { expected, actual };
    replay("an output with other column names", ids(), orders("1 10"), Vec::new())
        .output("order_id", "1")
        .check(&unique_law(&["id"], false), WrongOutput(renamed));
}
