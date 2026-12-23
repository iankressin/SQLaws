#![cfg(test)]

use sqlws_rs::axioms::{Interval, foreign_key, no_overlap};
use sqlws_rs::laws::{
    CountOptions, at_least_once, at_most_once, finite, not_null, preserves_count, preserves_sum,
    unique,
};
use sqlws_rs::sql::{TableName, column};
use sqlws_rs::{
    AnnotatedQuery, CellValue, CheckError, ColumnName, Counterexample, Error, Param, Query, RawSql,
    ReportOutcome, ReportViolation, ReportedResult, Result, Source, Statement, VerificationBound,
    Verifier, fields, format_cell, parse_schema_toml, with_params,
};

const SCHEMA: &str = include_str!("fixtures/schema.toml");
const OFFERS: &str = r#"
max_bound = 2
tables = [
  { name = "offers", columns = [{ name = "price", type = "numeric(38,2)", nullable = false }] },
  { name = "orders", columns = [{ name = "id", type = "int" }] },
]
"#;
const REPORT: &str = "SELECT o.order_id, COUNT(*) AS payment_count
    FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id";

#[test]
fn annotated_and_application_results_agree() {
    let toml = include_str!("fixtures/qualified.toml");
    let schema = parse_schema_toml(toml).unwrap();
    let verifier = Verifier::from_toml(toml).unwrap();
    let sql = "SELECT id FROM public.orders";
    let annotated = format!("-- @law unique(id)\n-- @law not_null(id)\n{sql}");
    let bound = VerificationBound::MIN;
    let prepared = AnnotatedQuery::prepare(&annotated, &schema, Some(bound)).unwrap();
    let laws = [unique(column("id")), not_null(column("id"))];
    let case = verifier.query(sql, &laws).unwrap().bound(bound);
    let reports = verifier.verify_all([case]).unwrap();
    let [report] = reports.as_slice() else { panic!("expected one report") };

    assert_eq!(prepared.bound(), report.bound);
    assert_eq!(prepared.verify().unwrap(), report.results);
    let text = report.to_string();
    assert!(text.contains("PASS  unique(id"), "{text}");
    assert!(text.contains("FAIL  not_null(id)"), "{text}");
    assert!(text.contains("id is NULL"), "{text}");
    assert!(text.contains("Query output (1 row)\n    id = <NULL>"), "{text}");
}

fn rows(result: &ReportedResult) -> &Counterexample {
    let ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) = &result.outcome
    else {
        panic!("expected row evidence for {result:?}");
    };
    counterexample
}

#[test]
fn explicit_postgres_matches_the_default_for_scoped_laws_and_parameters() {
    let run = |toml: &str| {
        let verifier = Verifier::from_toml(toml).unwrap();
        let sql = "SELECT price FROM offers WHERE price = $1";
        let laws = [
            finite(column("price")),
            preserves_count("orders", CountOptions::default()),
            unique(column("price")),
        ];
        verifier
            .verify_all([
                verifier.query(sql, &laws).unwrap().bound(VerificationBound::MIN),
                verifier.query(sql, &laws).unwrap(),
                verifier.query(with_params(sql, [Param::null()]), &laws).unwrap(),
            ])
            .unwrap()
    };
    let reports = run(OFFERS);
    assert_eq!(reports, run(&format!("{OFFERS}\n[session]\ndialect = 'postgres'")));
    let [one, two, empty] = reports.as_slice() else { panic!("expected three reports") };
    assert_eq!([one.bound.get(), two.bound.get()], [1, 2]);
    assert!(matches!(
        one.results[2].outcome,
        ReportOutcome::Proven { bound: VerificationBound::MIN, .. }
    ));
    let non_finite = rows(&two.results[0]);
    assert_eq!(non_finite.inputs.len(), 1);
    assert_eq!(format_cell(&non_finite.parameters[&two.parameters[0].position]), "NaN");
    let duplicates = &rows(&two.results[2]).output.rows;
    assert!(matches!(duplicates.as_slice(), [left, right] if left == right));
    let count = rows(&empty.results[1]);
    assert_eq!(count.inputs.len(), 2);
    assert_eq!(count.parameters[&empty.parameters[0].position], CellValue::Null);
    assert!(count.output.rows.is_empty());
}

#[test]
fn presto_folds_projection_names_and_keeps_decimals_finite_across_law_scopes() {
    let sql = r#"SELECT price AS "OfferPrice" FROM offers"#;
    let laws = [preserves_count("orders", CountOptions::default()), finite(column("OfferPrice"))];
    let default = Verifier::from_toml(OFFERS).unwrap().verify(sql, &laws).unwrap();
    let non_finite = rows(&default.results[1]);
    assert_eq!(non_finite.inputs.len(), 1);
    assert_eq!(non_finite.output.columns, [ColumnName::new("OfferPrice")]);
    assert_eq!(format_cell(&non_finite.output.rows[0].cells[0]), "NaN");

    let schema =
        format!("{OFFERS}\n[session]\ndialect = 'presto'\ncatalog = 'store'\nschema = 'sales'");
    let report = Verifier::from_toml(&schema).unwrap().verify(sql, &laws).unwrap();
    let count = rows(&report.results[0]);
    assert_eq!(count.inputs.len(), 2);
    assert_eq!(count.output.columns, [ColumnName::new("offerprice")]);
    assert!(
        matches!(report.results[1].outcome, ReportOutcome::Proven { bound, .. } if bound == report.bound)
    );
}

#[test]
fn a_counterexample_is_a_completed_check_and_a_failed_assertion() {
    let base = Verifier::from_toml(SCHEMA).unwrap();
    let verifier = base
        .with_axioms([foreign_key("payments", "order_id", "orders", "order_id")
            .because("Enforced at write time")])
        .unwrap();
    let count =
        CountOptions::default().output(column("payment_count")).by("order_id", column("order_id"));
    let laws = [unique(column("order_id")), preserves_count("payments", count)];
    let report = verifier.verify(REPORT, &laws).unwrap();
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
    verifier.assert_sql(fixed.as_str(), &laws).unwrap();
    assert!(!base.verify(fixed, &laws).unwrap().passed());
}

#[test]
fn typed_totals_keep_the_input_schema_filter_and_grouping_keys() {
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
    )
    .unwrap();
    let orders = TableName::qualified("billing", "orders");
    let sql = "SELECT id AS buyer, amount AS total FROM billing.orders WHERE amount > 0";
    let filtered = || CountOptions::default().by("id", column("buyer")).filtered();
    verifier
        .assert_sql(
            sql,
            &[
                at_least_once(orders.clone(), filtered()),
                at_most_once(orders.clone(), filtered()),
                preserves_sum(orders.clone(), "amount", column("total"), filtered()),
            ],
        )
        .unwrap();
    let all = CountOptions::default().by("id", column("buyer"));
    let report = verifier.verify(sql, &[preserves_count(orders, all)]).unwrap();
    assert!(!report.passed());
}

#[test]
fn totals_add_the_rows_and_sums_of_more_tables() {
    let verifier = Verifier::from_toml(
        r#"
max_bound = 2
tables = [
  { name = "store", columns = [{ name = "customer", type = "int" }, { name = "amount", type = "int" }] },
  { name = "web", schema = "shop", columns = [{ name = "customer", type = "int" }, { name = "paid", type = "numeric" }] },
]
"#,
    )
    .unwrap();
    let web = || TableName::qualified("shop", "web");
    let per_customer = CountOptions::default().by("customer", column("customer"));
    let laws = [
        preserves_count("store", CountOptions::default().plus_rows(web())),
        preserves_sum("store", "amount", column("amount"), per_customer.plus_sum(web(), "paid")),
    ];
    let all = "SELECT customer, amount FROM store UNION ALL SELECT customer, paid FROM shop.web";
    verifier.assert_sql(all, &laws).unwrap();
    let report = verifier.verify(all.replace("ALL SELECT", "SELECT"), &laws).unwrap();
    assert!(report.results.iter().all(|result| result.violation.is_some()), "{report}");

    let sum_without_a_column = CountOptions::default().plus_rows("web");
    let law = preserves_sum("store", "amount", column("amount"), sum_without_a_column);
    let error = verifier.verify(all, &[law]).unwrap_err().to_string();
    assert!(error.contains("a list of table columns"), "{error}");
}

#[test]
fn invalid_or_empty_checks_cannot_pass() {
    let v = Verifier::from_toml(SCHEMA).unwrap();
    assert!(matches!(v.verify_all([]), Err(CheckError::EmptyBatch)));
    let sql = "SELECT order_id FROM orders";
    assert!(matches!(v.assert_sql(sql, &[]), Err(Error::Check(_))));
    assert!(matches!(v.assert_sql(sql, &[unique(column("typo"))]), Err(Error::Check(_))));
    assert!(v.with_axioms([foreign_key("payments", "typo", "orders", "order_id")]).is_err());
}

#[test]
fn batch_preserves_query_order_bounds_and_sql_bag_semantics() {
    let v = Verifier::from_toml(SCHEMA).unwrap();
    let sql = "SELECT order_id FROM payments";
    let laws = [unique(column("order_id"))];
    let reports = v
        .verify_all([
            v.query(sql, &laws).unwrap().named("one").bound(VerificationBound::MIN),
            v.query(sql, &laws).unwrap().named("two or more"),
            v.query("SELECT order_id FROM payments WHERE FALSE", &laws).unwrap().named("empty"),
        ])
        .unwrap();
    let summary: Vec<_> = reports.iter().map(|r| (r.name.as_str(), r.passed())).collect();
    assert_eq!(summary, [("one", true), ("two or more", false), ("empty", true)]);
}

#[test]
fn scoped_intervals_do_not_change_the_base_verifier() {
    let base = Verifier::from_toml(
        r#"tables = [{ name = "prices", columns = [
        { name = "plan", type = "int", nullable = false },
        { name = "lo", type = "int" }, { name = "hi", type = "int" }
    ] }]"#,
    )
    .unwrap();
    let interval = Interval::new("lo", "hi").by("plan");
    let v = base.with_axioms([no_overlap("prices", interval)]).unwrap();
    let sql = "SELECT plan FROM prices WHERE lo <= 10 AND 10 < hi";
    let laws = [unique(column("plan"))];
    assert!(!base.verify(sql, &laws).unwrap().passed());
    v.assert_sql(sql, &laws).unwrap();
    assert!(!v.verify(sql.replace("10 < hi", "10 <= hi"), &laws).unwrap().passed());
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
fn typed_laws_check_the_original_row_and_map_renamed_fields() {
    let v = Verifier::from_toml(SCHEMA).unwrap();
    let query = Orders;
    let row = fields!(&query, order_id, total => "payment_count");
    v.assert(query, &[unique(row.order_id), not_null(row.total)]).unwrap();
    let row = fields!(OrderReport { order_id, total });
    let Err(Error::Check(error)) = v.assert(Orders, &[not_null(row.total)]) else {
        panic!("expected a missing SQL alias");
    };
    assert!(matches!(*error, CheckError::Projection { field, column, available }
        if field == "total" && column == "total" && available == ["order_id", "payment_count"]));
}
