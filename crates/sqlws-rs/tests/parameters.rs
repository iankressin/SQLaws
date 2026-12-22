#![cfg(test)]

use sqlws_rs::axioms::{Interval, no_overlap};
use sqlws_rs::laws::{CountOptions, not_null, preserves_count, unique};
use sqlws_rs::sql::column;
use sqlws_rs::{
    CellValue, CheckError, Counterexample, Param, ParameterKey, Query, RawSql, ReportOutcome,
    ReportViolation, Result, SqlRow, SqlType, Statement, Verifier, format_cell, parse_schema_toml,
    with_params,
};

const SCHEMA: &str = include_str!("fixtures/schema.toml");
const PAYMENTS: &str = "SELECT payment_id FROM payments WHERE payment_id = $1 AND order_id = $2";
const PRESTO: &str = r"
max_bound = 2
[session]
dialect = 'presto'
catalog = 'store'
schema = 'sales'
[[tables]]
name = 'offers'
columns = [{ name = 'id', type = 'int' }, { name = 'amount', type = 'numeric(38,2)' }]
";

#[derive(Clone, Copy)]
struct PaymentLookup;

impl Query for PaymentLookup {
    type Adapter = RawSql;
    type Row = SqlRow;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(PAYMENTS).with_parameter_names(["payment", "order"]))
    }
}

enum PaymentParam {
    Order,
}

impl ParameterKey<PaymentLookup> for PaymentParam {
    fn name(&self) -> &str {
        match self {
            Self::Order => "order",
        }
    }
}

#[test]
fn fixed_named_and_positional_inputs_have_equal_reports_and_replay() {
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let laws = [unique(column("payment_id"))];
    let named = with_params(PaymentLookup, [(PaymentParam::Order, Param::fixed(42))]);
    let positional = with_params(PaymentLookup, [Param::symbolic(), Param::fixed(42)]);
    let report = verifier.verify(named, &laws).unwrap();
    assert_eq!(report, verifier.verify(positional, &laws).unwrap());
    let [payment, order] = report.parameters.as_slice() else { panic!("expected two inputs") };
    assert_eq!(payment.fixed, None);
    assert!(payment.nullable);
    assert_eq!(order.name.as_deref(), Some("order"));
    assert_eq!(order.fixed, Some(CellValue::Int(42)));
    let ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) =
        &report.results[0].outcome
    else {
        panic!("duplicate payment ids are allowed");
    };
    let CellValue::Int(value) = counterexample.parameters[&payment.position] else {
        panic!("a null parameter would match no rows");
    };
    assert_eq!(counterexample.parameters[&order.position], CellValue::Int(42));
    let replay =
        with_params(PAYMENTS, [Param::fixed(i64::try_from(value).unwrap()), Param::fixed(42)]);
    assert!(!verifier.verify(replay, &laws).unwrap().passed());
    assert!(report.to_string().contains("$2 (order) = 42"));
    assert!(verifier.verify(PAYMENTS, &laws).unwrap().parameters.iter().all(|p| p.fixed.is_none()));
}

fn row_evidence(report: &sqlws_rs::Report) -> &Counterexample {
    let ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) =
        &report.results[0].outcome
    else {
        panic!("expected row evidence for {report}");
    };
    counterexample
}

#[test]
fn presto_binds_question_marks_in_source_order() {
    let verifier = Verifier::from_toml(PRESTO).unwrap();
    let sql = "SELECT CAST(? AS BIGINT) AS tag, '?' AS literal_text, id -- ?
               FROM offers /* ? */ WHERE id = ? AND id = 2";
    let query = |id| with_params(sql, [Param::fixed(11), id]);
    let laws = [unique(column("tag"))];
    let report = verifier.verify(query(Param::symbolic()), &laws).unwrap();
    let [tag, id] = report.parameters.as_slice() else { panic!("expected two inputs") };
    assert_eq!([tag.position.get(), id.position.get()], [1, 2]);
    assert_eq!(tag.fixed, Some(CellValue::Int(11)));
    assert_eq!(id.fixed, None);
    assert_eq!(id.ty, SqlType::Int);
    let counterexample = row_evidence(&report);
    assert_eq!(counterexample.parameters[&tag.position], CellValue::Int(11));
    assert_eq!(counterexample.parameters[&id.position], CellValue::Int(2));
    let [left, right] = counterexample.output.rows.as_slice() else { panic!("expected two rows") };
    assert_eq!(left.cells, [CellValue::Int(11), CellValue::Text("?".into()), CellValue::Int(2)]);
    assert_eq!(left, right);

    let counts = [preserves_count("offers", CountOptions::default())];
    let empty = verifier.verify(query(Param::null()), &counts).unwrap();
    let filtered = row_evidence(&empty);
    assert_eq!(filtered.parameters[&id.position], CellValue::Null);
    assert!(filtered.output.rows.is_empty());
}

#[test]
fn presto_preserves_exact_typed_decimal_assignments_in_witnesses() {
    const MAX: &str = "999999999999999999999999999999999999.99";
    let verifier = Verifier::from_toml(PRESTO).unwrap();
    let sql = "SELECT amount FROM offers WHERE amount = ?";
    let laws = [unique(column("amount"))];
    for (input, expected) in [("2.50", "2.5"), ("-1.25", "-1.25"), (MAX, MAX)] {
        let amount = Param::fixed(input).typed(SqlType::Numeric);
        let report = verifier.verify(with_params(sql, [amount]), &laws).unwrap();
        let [parameter] = report.parameters.as_slice() else { panic!("expected one input") };
        assert_eq!(parameter.ty, SqlType::Numeric);
        assert_eq!(parameter.parsed_from.as_deref(), Some(input));
        let counterexample = row_evidence(&report);
        let value = &counterexample.parameters[&parameter.position];
        assert_eq!(format_cell(value), expected);
        assert_eq!(parameter.fixed.as_ref(), Some(value));
        assert_eq!(&counterexample.output.rows[0].cells[0], value);
    }
}

#[test]
fn presto_fixed_decimal_bindings_preserve_scale_in_projections_and_predicates() {
    let verifier = Verifier::from_toml(PRESTO).unwrap();
    let laws = [not_null(column("amount"))];
    for (expression, value, accepted) in [
        ("?", "0.00", true),
        ("CAST(? AS DECIMAL(38,38))", "0.0", true),
        ("CAST(? AS DECIMAL(38,38))", "0", false),
        ("2.50 = ?", "0.00", true),
        ("? = DECIMAL '99999999999999999999999999999999999999'", "0.00", false),
        ("0.0 IN (DECIMAL '99999999999999999999999999999999999999', ?)", "0.00", false),
        ("0.0 BETWEEN ? AND DECIMAL '99999999999999999999999999999999999999'", "0.00", false),
    ] {
        let sql = format!("SELECT {expression} AS amount FROM offers");
        let parameter = Param::fixed(value).typed(SqlType::Numeric);
        let result = verifier.verify(with_params(sql.as_str(), [parameter]), &laws);
        if accepted {
            let report = result.unwrap_or_else(|error| panic!("{sql}: {error}"));
            assert!(report.passed(), "{sql}: {report}");
            assert_eq!(report.parameters[0].parsed_from.as_deref(), Some(value));
        } else {
            assert!(matches!(result, Err(CheckError::Frontend(_))), "{sql}: {result:?}");
        }
    }
}

#[test]
fn presto_accepts_only_bare_question_marks_in_application_expressions() {
    let schema = parse_schema_toml(PRESTO).unwrap();
    assert!(schema.lower_sql("SELECT id FROM offers WHERE id = ?").is_err());
    let verifier: Verifier = Verifier::from_adapter_schema(schema);
    let laws = [not_null(column("id"))];
    for sql in [
        "SELECT id FROM offers WHERE id = $1",
        "SELECT id FROM offers WHERE id = ?1",
        "SELECT id FROM offers ORDER BY id LIMIT ?",
    ] {
        let result = verifier.verify(with_params(sql, [Param::fixed(1)]), &laws);
        assert!(matches!(result, Err(CheckError::Frontend(_))), "{sql}: {result:?}");
    }
}

#[test]
fn presto_rejects_unsupported_parameter_domains_before_solving() {
    let verifier = Verifier::from_toml(PRESTO).unwrap();
    let laws = [not_null(column("amount"))];
    let project = "SELECT ? AS amount FROM offers";
    let filter = "SELECT amount FROM offers WHERE amount = ?";
    let decimal = |value: &str| Param::fixed(value).typed(SqlType::Numeric);
    for (sql, parameter) in [
        (project, Param::symbolic().typed(SqlType::Timestamp)),
        (project, Param::symbolic().typed(SqlType::Numeric)),
        (filter, Param::symbolic()),
        (project, decimal("NaN")),
        (project, decimal("Infinity")),
        (project, decimal("999999999999999999999999999999999999999")),
        (filter, decimal("1.235")),
        (
            "SELECT amount FROM offers WHERE DECIMAL '99999999999999999999999999999999999999' = ?",
            decimal("0.00"),
        ),
    ] {
        let result = verifier.verify(with_params(sql, [parameter.clone()]), &laws);
        assert!(matches!(result, Err(CheckError::Frontend(_))), "{sql} {parameter:?}: {result:?}");
    }
}

#[test]
fn named_overrides_follow_the_rendered_mapping_when_filters_move() {
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let reordered = "SELECT payment_id FROM payments WHERE order_id = $1 AND payment_id = $2";
    let query = || Statement::new(reordered).with_parameter_names(["order", "payment"]);
    let laws = [unique(column("payment_id"))];
    let named = with_params(query(), [("order", Param::fixed(42))]);
    let positional = with_params(query(), [Param::symbolic(), Param::fixed(42)]);
    let named = verifier.verify_sql(named, &laws).unwrap();
    let positional = verifier.verify_sql(positional, &laws).unwrap();
    let fixed = |report: &sqlws_rs::Report| {
        report.parameters.iter().find(|p| p.fixed.is_some()).unwrap().name.clone()
    };
    assert_eq!(fixed(&named).as_deref(), Some("order"));
    assert_eq!(fixed(&positional).as_deref(), Some("payment"));
}

#[test]
fn active_prices_use_one_instant_and_half_open_periods() {
    let base = Verifier::from_toml(
        r#"tables = [{ name = "prices", columns = [
        { name = "plan_id", type = "int", nullable = false },
        { name = "starts_at", type = "timestamp", nullable = false },
        { name = "ends_at", type = "timestamp", nullable = false }
    ] }]"#,
    )
    .unwrap();
    let interval = Interval::new("starts_at", "ends_at").by("plan_id");
    let billing = base.with_axioms([no_overlap("prices", interval)]).unwrap();
    let policies = [unique(column("plan_id"))];
    let sql = "SELECT plan_id FROM prices WHERE starts_at <= $1 AND $2 < ends_at";
    let same_instant = |sql: &str| Statement::new(sql).with_parameter_names(["now", "now"]);
    assert!(!base.verify_sql(same_instant(sql), &policies).unwrap().passed());
    assert!(!billing.verify_sql(sql, &policies).unwrap().passed());
    billing.assert_sql(same_instant(sql), &policies).unwrap();
    let inclusive = sql.replace("$2 <", "$2 <=");
    let report = billing.verify_sql(same_instant(&inclusive), &policies).unwrap();
    let ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) =
        &report.results[0].outcome
    else {
        panic!("two adjacent periods can include their shared endpoint");
    };
    let [start, end] = report.parameters.as_slice() else { panic!("expected two positions") };
    assert_eq!(start.shared_position, end.shared_position);
    assert_eq!(
        counterexample.parameters[&start.position],
        counterexample.parameters[&end.position]
    );
}

#[test]
fn an_unused_cte_still_has_a_replayable_parameter_assignment() {
    let sql = "WITH u AS (SELECT order_id FROM orders WHERE amount = $1)
               SELECT payment_id FROM payments";
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let laws = [unique(column("payment_id"))];
    let report = verifier.verify(with_params(sql, [Param::symbolic().not_null()]), &laws).unwrap();
    let ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) =
        &report.results[0].outcome
    else {
        panic!("payment ids need not be unique");
    };
    let CellValue::Int(value) = counterexample.parameters[&report.parameters[0].position] else {
        panic!("the unused parameter must still be a valid non-null integer");
    };
    let replay = with_params(sql, [Param::fixed(i64::try_from(value).unwrap())]);
    assert!(!verifier.verify(replay, &laws).unwrap().passed());
}

#[test]
fn all_rows_share_one_value_even_in_a_copied_probe() {
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let sql = "SELECT payment_id FROM payments WHERE order_id = $1";
    let filtered = [preserves_count("payments", CountOptions::default().filtered())];
    verifier.assert_sql(sql, &filtered).unwrap();
    let all = [preserves_count("payments", CountOptions::default())];
    assert!(!verifier.verify(sql, &all).unwrap().passed());
    let sql = "SELECT order_id FROM orders WHERE amount = $1 AND amount <> $1";
    verifier.assert_sql(sql, &[unique(column("order_id"))]).unwrap();
}

#[test]
fn null_and_independent_positions_follow_sql_three_valued_logic() {
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let laws = [unique(column("payment_id"))];
    let repeated = "SELECT payment_id FROM payments WHERE order_id = $1 AND order_id <> $1";
    let distinct = "SELECT payment_id FROM payments WHERE order_id = $1 AND order_id <> $2";
    verifier.assert_sql(repeated, &laws).unwrap();
    assert!(!verifier.verify(distinct, &laws).unwrap().passed());
    verifier.assert_sql(with_params(distinct, [Param::null()]), &laws).unwrap();
    let project = "SELECT $1 AS id FROM payments";
    let laws = [not_null(column("id"))];
    let any = Param::symbolic().typed(SqlType::Int);
    let nullable = verifier.verify(with_params(project, [any.clone()]), &laws).unwrap();
    assert!(!nullable.passed());
    verifier.assert_sql(with_params(project, [any.not_null()]), &laws).unwrap();
}

#[test]
fn names_are_never_inferred_and_extra_positions_never_pass() {
    let verifier = Verifier::from_toml(SCHEMA).unwrap();
    let laws = [unique(column("payment_id"))];
    let missing = with_params(PAYMENTS, [("order", Param::fixed(42))]);
    assert!(matches!(verifier.verify(missing, &laws), Err(CheckError::UnknownName(_))));
    let extra = with_params(PAYMENTS, [Param::symbolic(), Param::fixed(1), Param::symbolic()]);
    assert!(verifier.verify(extra, &laws).is_err());
    let conflict =
        with_params(PaymentLookup, [("order", Param::fixed(1)), ("order", Param::fixed(2))]);
    assert!(matches!(verifier.verify(conflict, &laws), Err(CheckError::DuplicateName(_))));
    assert!(verifier.verify(with_params(PAYMENTS, [Param::null().not_null()]), &laws).is_err());
}
