#![cfg(all(test, feature = "sqlx"))]

use sqlws::axioms::foreign_key;
use sqlws::laws::{CountOptions, not_null, preserves_count, unique};
use sqlws::sql::column;
use sqlws::{CellValue, CheckError, Param, Result, Source, Verifier, fields, with_params};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Postgres, QueryBuilder, Row, query, query_as, query_scalar};

const SCHEMA: &str = include_str!("fixtures/schemas/schema.toml");
const REPORT: &str = "SELECT o.order_id, COUNT(*) AS payment_count
    FROM orders o LEFT JOIN payments p ON p.order_id = o.order_id GROUP BY o.order_id";

struct OrderReport {
    order_id: i64,
    total: i64,
}

impl FromRow<'_, PgRow> for OrderReport {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self { order_id: row.try_get("order_id")?, total: row.try_get("payment_count")? })
    }
}

#[test]
fn query_as_keeps_the_row_type_and_distinguishes_unpaid_orders() -> Result<()> {
    let verifier = Verifier::from_sqlx(SCHEMA)?
        .with_axioms([foreign_key("payments", "order_id", "orders", "order_id")])?;
    let report = query_as::<Postgres, OrderReport>(REPORT);
    let row = fields!(&report, order_id, total => "payment_count");
    let count = CountOptions::default().output(row.total).by("order_id", row.order_id);
    let laws = [unique(row.order_id), preserves_count("payments", count)];
    let result = verifier.verify(report, &laws)?;
    assert_eq!(result.schema_source, Source::Schema);
    assert!(result.results[0].violation.is_none());
    assert!(result.results[1].violation.is_some());
    let corrected = REPORT.replace("COUNT(*)", "COUNT(p.order_id)");
    verifier.assert(query_as::<Postgres, OrderReport>(&corrected), &laws)
}

#[test]
fn a_map_can_return_a_local_row_with_a_raw_identifier() -> Result<()> {
    struct Entry {
        r#type: i64,
    }

    let verifier = Verifier::from_sqlx(SCHEMA)?;
    let mapped = query::<Postgres>("SELECT order_id AS type FROM orders")
        .try_map(|row| Ok(Entry { r#type: row.try_get("type")? }));
    let row = fields!(&mapped, r#type);
    verifier.assert(mapped, &[unique(row.r#type)])
}

#[test]
fn mapping_a_rust_field_to_a_missing_label_is_an_error() -> Result<()> {
    let verifier = Verifier::from_sqlx(SCHEMA)?;
    let report = query_as::<Postgres, OrderReport>(REPORT);
    let row = fields!(&report, total);
    assert!(matches!(verifier.verify(report, &[not_null(row.total)]),
        Err(CheckError::Projection { field, .. }) if field == "total"));
    Ok(())
}

#[test]
fn statement_and_builder_ignore_the_sample_binds_and_accept_fixed_inputs() -> Result<()> {
    let verifier = Verifier::from_sqlx(SCHEMA)?;
    let sql = "SELECT payment_id FROM payments WHERE order_id = $1";
    let lookup = || query::<Postgres>(sql).bind(77_i64);
    let mut builder =
        QueryBuilder::<Postgres>::new("SELECT payment_id FROM payments WHERE order_id = ");
    builder.push_bind(12_i64);
    let laws = [unique(column("payment_id"))];
    let cases = [
        verifier.query(lookup(), &laws)?.named("statement"),
        verifier.query(builder, &laws)?.named("builder"),
        verifier.query(with_params(lookup(), [Param::null()]), &laws)?.named("no rows"),
        verifier.query_sql(sql, &laws)?.named("inline"),
    ];
    let reports = verifier.verify_all(cases)?;
    for result in &reports[..2] {
        assert!(!result.passed());
        assert_eq!(result.parameters[0].fixed, None);
    }
    assert!(reports[2].passed());
    assert_eq!(reports[2].parameters[0].fixed, Some(CellValue::Null));
    assert_eq!(reports[3].parameters, verifier.verify_sql(sql, &laws)?.parameters);
    assert_eq!(reports[3].results, reports[0].results);
    Ok(())
}

#[test]
fn scalar_queries_use_the_sql_label() -> Result<()> {
    let scalar = query_scalar::<Postgres, i64>("SELECT order_id FROM orders");
    Verifier::from_sqlx(SCHEMA)?.assert(scalar, &[unique(column("order_id"))])
}

#[cfg(feature = "schema")]
#[test]
fn generated_input_keys_work_with_sqlx_rows() -> Result<()> {
    mod db {
        sqlws::schema!("tests/fixtures/schemas/schema.toml");
    }
    let verifier = Verifier::from_sqlx(db::SCHEMA)?;
    let report = query_as::<Postgres, OrderReport>(REPORT);
    let row = fields!(&report, order_id);
    let per_order = CountOptions::default().by(db::orders::ORDER_ID, row.order_id);
    verifier.assert(report, &[preserves_count(db::orders::TABLE, per_order)])
}
