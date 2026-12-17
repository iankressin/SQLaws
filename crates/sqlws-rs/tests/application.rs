#![cfg(test)]

use sqlws_rs::axioms::{Interval, foreign_key, no_overlap};
use sqlws_rs::laws::{
    CountOptions, at_least_once, at_most_once, not_null, preserves_count, preserves_sum, unique,
};
use sqlws_rs::sql::{TableName, column};
use sqlws_rs::{
    AnnotatedQuery, CheckError, ColumnName, Error, Query, RawSql, ReportOutcome, ReportViolation,
    Result, Source, Statement, VerificationBound, Verifier, fields, parse_schema_toml,
};

const SCHEMA: &str = include_str!("fixtures/schema.toml");
const REPORT: &str = "SELECT o.order_id, COUNT(*) AS payment_count
    FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id";

#[test]
fn annotated_and_application_results_agree() -> Result<(), Box<dyn std::error::Error>> {
    let toml = include_str!("fixtures/qualified.toml");
    let schema = parse_schema_toml(toml)?;
    let verifier = Verifier::from_toml(toml)?;
    let sql = "SELECT id FROM public.orders";
    let annotated = format!("-- @law unique(id)\n-- @law not_null(id)\n{sql}");
    let bound = VerificationBound::MIN;
    let prepared = AnnotatedQuery::prepare(&annotated, &schema, Some(bound))?;
    let laws = [unique(column("id")), not_null(column("id"))];
    let case = verifier.query(sql, &laws)?.bound(bound);
    let reports = verifier.verify_all([case])?;
    let [report] = reports.as_slice() else { panic!("expected one report") };

    assert_eq!(prepared.bound(), report.bound);
    assert_eq!(prepared.verify()?, report.results);
    let text = report.to_string();
    assert!(text.contains("PASS  unique(id"), "{text}");
    assert!(text.contains("FAIL  not_null(id)"), "{text}");
    assert!(text.contains("id is NULL"), "{text}");
    assert!(text.contains("Query output (1 row)\n    id = <NULL>"), "{text}");
    Ok(())
}

#[test]
fn a_counterexample_is_a_completed_check_and_a_failed_assertion() -> Result<()> {
    let base = Verifier::from_toml(SCHEMA)?;
    let verifier = base
        .with_axioms([foreign_key("payments", "order_id", "orders", "order_id")
            .because("Enforced at write time")])?;
    let count =
        CountOptions::default().output(column("payment_count")).by("order_id", column("order_id"));
    let laws = [unique(column("order_id")), preserves_count("payments", count)];
    let report = verifier.verify(REPORT, &laws)?;
    assert!(!report.passed());
    let [id, total] = report.results.as_slice() else { panic!("expected two results") };
    assert_eq!(id.violation, None);
    assert!(total.violation.is_some());
    let ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) = &total.outcome
    else {
        panic!("expected row evidence, got: {:?}", total.outcome)
    };
    let columns: Vec<_> = counterexample.output.columns.iter().map(ColumnName::as_str).collect();
    assert_eq!(columns, ["order_id", "payment_count"]);
    assert!(report.assumptions.iter().any(|assumption| {
        assumption.source == Source::Application
            && assumption.because.as_deref() == Some("Enforced at write time")
    }));
    assert!(matches!(report.assert(), Err(Error::Violated(_))));
    let fixed = REPORT.replace("COUNT(*)", "COUNT(p.order_id)");
    verifier.assert_sql(fixed.as_str(), &laws)?;
    assert!(!base.verify(fixed, &laws)?.passed());
    Ok(())
}

#[test]
fn typed_totals_keep_the_input_schema_filter_and_grouping_keys() -> Result<()> {
    let verifier = Verifier::from_toml(
        r#"
max_bound = 2
[[tables]]
name = "orders"
columns = [{ name = "id", type = "int" }]
[[tables]]
schema = "billing"
name = "orders"
columns = [{ name = "id", type = "int" }, { name = "amount", type = "int" }]
"#,
    )?;
    let orders = TableName::qualified("billing", "orders");
    let sql = "SELECT id AS buyer, amount AS total FROM billing.orders WHERE amount > 0";
    let filtered = || CountOptions::default().by("id", column("buyer")).filtered();
    verifier.assert_sql(
        sql,
        &[
            at_least_once(orders.clone(), filtered()),
            at_most_once(orders.clone(), filtered()),
            preserves_sum(orders.clone(), "amount", column("total"), filtered()),
        ],
    )?;
    let all = CountOptions::default().by("id", column("buyer"));
    let report = verifier.verify(sql, &[preserves_count(orders, all)])?;
    assert!(!report.passed());
    Ok(())
}

#[test]
fn invalid_or_empty_checks_cannot_pass() -> Result<()> {
    let v = Verifier::from_toml(SCHEMA)?;
    assert!(matches!(v.verify_all([]), Err(CheckError::EmptyBatch)));
    let sql = "SELECT order_id FROM orders";
    assert!(matches!(v.assert_sql(sql, &[]), Err(Error::Check(_))));
    assert!(matches!(v.assert_sql(sql, &[unique(column("typo"))]), Err(Error::Check(_))));
    assert!(v.with_axioms([foreign_key("payments", "typo", "orders", "order_id")]).is_err());
    Ok(())
}

#[test]
fn batch_preserves_query_order_bounds_and_sql_bag_semantics() -> Result<()> {
    let v = Verifier::from_toml(SCHEMA)?;
    let sql = "SELECT order_id FROM payments";
    let laws = [unique(column("order_id"))];
    let reports = v.verify_all([
        v.query(sql, &laws)?.named("one").bound(VerificationBound::MIN),
        v.query(sql, &laws)?.named("two or more"),
        v.query("SELECT order_id FROM payments WHERE FALSE", &laws)?.named("empty"),
    ])?;
    let summary: Vec<_> = reports.iter().map(|r| (r.name.as_str(), r.passed())).collect();
    assert_eq!(summary, [("one", true), ("two or more", false), ("empty", true)]);
    Ok(())
}

#[test]
fn scoped_intervals_do_not_change_the_base_verifier() -> Result<()> {
    let base = Verifier::from_toml(
        r#"tables = [{ name = "prices", columns = [
        { name = "plan", type = "int", nullable = false },
        { name = "lo", type = "int" }, { name = "hi", type = "int" }
    ] }]"#,
    )?;
    let interval = Interval::new("lo", "hi").by("plan");
    let v = base.with_axioms([no_overlap("prices", interval)])?;
    let sql = "SELECT plan FROM prices WHERE lo <= 10 AND 10 < hi";
    let laws = [unique(column("plan"))];
    assert!(!base.verify(sql, &laws)?.passed());
    v.assert_sql(sql, &laws)?;
    assert!(!v.verify(sql.replace("10 < hi", "10 <= hi"), &laws)?.passed());
    Ok(())
}

struct OrderReport {
    order_id: i64,
    total: i64,
}

struct Orders;

impl Query for Orders {
    type Adapter = RawSql;
    type Row = OrderReport;

    fn render(self) -> Result<Statement, CheckError> {
        REPORT.render()
    }
}

#[test]
fn typed_laws_check_the_original_row_and_map_renamed_fields() -> Result<()> {
    let v = Verifier::from_toml(SCHEMA)?;
    let query = Orders;
    let row = fields!(&query, order_id, total => "payment_count");
    v.assert(query, &[unique(row.order_id), not_null(row.total)])?;
    let row = fields!(OrderReport { order_id, total });
    let Err(Error::Check(error)) = v.assert(Orders, &[not_null(row.total)]) else {
        panic!("expected a missing SQL alias");
    };
    assert!(matches!(*error, CheckError::Projection { field, column, available }
        if field == "total" && column == "total" && available == ["order_id", "payment_count"]));
    Ok(())
}
