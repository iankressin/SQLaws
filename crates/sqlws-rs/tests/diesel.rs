#![cfg(test)]
#![cfg(feature = "diesel")]

use diesel::data_types::{PgDate, PgNumeric, PgTimestamp};
use diesel::dsl::{exists, sql};
use diesel::pg::Pg;
use diesel::prelude::*;
use sqlws_rs::adapters::Diesel;
use sqlws_rs::axioms::{self, foreign_key};
use sqlws_rs::laws::{CountOptions, not_null, preserves_count, unique};
use sqlws_rs::{
    CheckError, Error, InputColumn, Param, Report, Result, Schema, Source, SqlType, Statement,
    UnmappedQuery, Verifier, fields, with_params,
};

use schema::sql_types::OrderStatus;
use schema::{billing, ledger, order_lines, orders};

pub mod schema {
    pub mod sql_types {
        #[derive(Debug, diesel::query_builder::QueryId, diesel::sql_types::SqlType)]
        #[diesel(postgres_type(name = "order_status"))]
        pub struct OrderStatus;
    }

    diesel::table! {
        use diesel::sql_types::*;
        use super::sql_types::OrderStatus;

        orders (order_id) {
            order_id -> Int4,
            customer_id -> Nullable<Int8>,
            note -> Varchar,
            paid -> Bool,
            total -> Numeric,
            due_on -> Date,
            created_at -> Timestamp,
            placed_at -> Timestamptz,
            external_id -> Uuid,
            status -> OrderStatus,
            tags -> Array<Nullable<Text>>,
        }
    }

    diesel::table! {
        order_lines (order_id, line_no) {
            order_id -> Int4,
            line_no -> Int4,
        }
    }

    diesel::table! {
        #[sql_name = "General Ledger"]
        ledger (account, entry) {
            entry -> Int8,
            #[sql_name = "Account, \"No\""]
            account -> Int8,
        }
    }

    pub mod billing {
        diesel::table! {
            billing.orders (id) {
                id -> Int8,
                order_id -> Int4,
            }
        }
    }

    diesel::joinable!(order_lines -> orders (order_id));
    diesel::allow_tables_to_appear_in_same_query!(order_lines, orders);
}

const FILE_WITHOUT_KEYS: &str = r#"tables = [{ name = "orders", columns = [
    { name = "order_id", type = "int", nullable = false },
    { name = "customer_id", type = "int" },
] }]"#;

#[derive(Queryable, Selectable)]
#[diesel(table_name = orders, check_for_backend(Pg))]
struct OrderRow {
    order_id: i32,
    customer_id: Option<i64>,
}

#[derive(Queryable)]
struct OrderKey {
    order_id: i32,
}

#[derive(Queryable)]
struct Customer {
    customer_id: Option<i64>,
}

#[derive(Queryable)]
struct LineKey {
    order_id: i32,
    line_no: i32,
}

#[derive(Queryable)]
struct LedgerKey {
    account: i64,
    entry: i64,
}

struct ExternalId {
    external_id: [u8; 16],
}

fn render(query: impl UnmappedQuery<Diesel>) -> String {
    let Statement { sql, parameters } = query.render_unmapped().unwrap();
    assert!(parameters.is_empty(), "{parameters:?}");
    sql
}

fn violation(outcome: Result<()>) -> Report {
    match outcome {
        Err(Error::Violated(report)) => *report,
        other => panic!("expected a counterexample, got {other:?}"),
    }
}

fn refusal(outcome: Result<()>) -> CheckError {
    match outcome {
        Err(Error::Check(error)) => *error,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_table_declaration_supplies_its_key_and_column_nullability() {
    let verifier = Verifier::from_diesel((orders::table,)).unwrap();
    let query = || orders::table.select(OrderRow::as_select());
    let row = fields!(OrderRow { order_id, customer_id });
    let per_order = CountOptions::default().by(orders::order_id, row.order_id);
    let laws =
        [unique(row.order_id), not_null(row.order_id), preserves_count(orders::table, per_order)];
    verifier.assert_as(query(), &row, &laws).unwrap();

    let report = violation(verifier.assert_as(query(), &row, &[unique(row.customer_id)]));
    assert_eq!(report.schema_source, Source::Adapter);
    assert!(!report.assumptions.is_empty());
    assert!(report.assumptions.iter().all(|item| item.source == Source::Adapter), "{report}");

    violation(verifier.assert_as(query(), &row, &[not_null(row.customer_id)]));
    let known = query().filter(orders::customer_id.is_not_null());
    verifier.assert_as(known, &row, &[not_null(row.customer_id)]).unwrap();
}

#[test]
fn a_composite_key_is_unique_only_as_a_whole() {
    let verifier = Verifier::from_diesel((order_lines::table, ledger::table)).unwrap();
    let row = fields!(LineKey { order_id, line_no });
    verifier.assert_as(order_lines::table, &row, &[unique([row.order_id, row.line_no])]).unwrap();
    violation(verifier.assert_as(order_lines::table, &row, &[unique(row.order_id)]));

    let row = fields!(LedgerKey { entry, account => "Account, \"No\"" });
    verifier.assert_as(ledger::table, &row, &[unique([row.account, row.entry])]).unwrap();
    violation(verifier.assert_as(ledger::table, &row, &[unique(row.account)]));
}

#[test]
fn same_named_tables_keep_their_own_schema() {
    let verifier = Verifier::from_diesel((orders::table, billing::orders::table)).unwrap();
    let query = billing::orders::table.select(billing::orders::order_id);
    let row = fields!(OrderKey { order_id });
    let same = preserves_count(billing::orders::table, CountOptions::default());
    verifier.assert_as(query, &row, &[same]).unwrap();
    let other = preserves_count(orders::table, CountOptions::default());
    violation(verifier.assert_as(query, &row, &[other]));
}

#[test]
fn bound_values_render_as_positions_in_the_sql_diesel_runs() {
    let query = orders::table
        .filter(orders::note.eq("private note"))
        .filter(orders::order_id.eq(4242))
        .select(orders::order_id);
    let expected = concat!(
        r#"SELECT "orders"."order_id" FROM "orders" "#,
        r#"WHERE (("orders"."note" = $1) AND ("orders"."order_id" = $2))"#
    );
    assert_eq!(render(query), expected);
    assert_eq!(render(query.into_boxed::<Pg>()), expected);

    let quoted = r#"SELECT "billing"."orders"."id" FROM "billing"."orders""#;
    assert_eq!(render(billing::orders::table.select(billing::orders::id)), quoted);
}

#[test]
fn column_types_reach_the_parameters_compared_with_them() {
    let verifier = Verifier::from_diesel((orders::table,)).unwrap();
    let one = PgNumeric::Positive { weight: 0, scale: 0, digits: vec![1] };
    let query = orders::table
        .filter(orders::note.ne("void"))
        .filter(orders::paid.eq(true))
        .filter(orders::total.gt(one))
        .filter(orders::due_on.ne(PgDate(0)))
        .filter(orders::created_at.lt(PgTimestamp(0)))
        .filter(orders::placed_at.ge(PgTimestamp(0)))
        .filter(orders::customer_id.eq(7_i64))
        .select(orders::customer_id);
    let row = fields!(Customer { customer_id });
    let report = violation(verifier.assert_as(query, &row, &[unique(row.customer_id)]));
    let types: Vec<_> = report.parameters.iter().map(|input| input.ty).collect();
    let expected = [
        SqlType::Text,
        SqlType::Bool,
        SqlType::Numeric,
        SqlType::Date,
        SqlType::Timestamp,
        SqlType::TimestampTz,
        SqlType::Int,
    ];
    assert_eq!(types, expected);
}

#[test]
fn unmodeled_types_compare_only_with_other_columns() {
    let base = Verifier::from_diesel((orders::table,)).unwrap();
    let query = orders::table.select(orders::external_id);
    let row = fields!(ExternalId { external_id });
    violation(base.assert_as(query, &row, &[unique(row.external_id)]));
    let keyed = base.with_axioms([axioms::unique(orders::table, orders::external_id)]).unwrap();
    keyed.assert_as(query, &row, &[unique(row.external_id)]).unwrap();

    let keys = orders::table.select(orders::order_id);
    let row = fields!(OrderKey { order_id });
    let laws = [unique(row.order_id)];
    let paid = keys.filter(orders::status.eq(sql::<OrderStatus>("'paid'")));
    let untagged = keys.filter(orders::tags.eq(sql("'{}'")));
    for outcome in [base.assert_as(paid, &row, &laws), base.assert_as(untagged, &row, &laws)] {
        let error = refusal(outcome).to_string();
        assert!(error.contains("comparing an opaque column with a string literal"), "{error}");
    }
}

#[test]
fn an_association_is_not_a_foreign_key() {
    let base = Verifier::from_diesel((orders::table, order_lines::table)).unwrap();
    let parent = orders::table.filter(orders::order_id.eq(order_lines::order_id));
    let query = order_lines::table.filter(exists(parent.select(orders::order_id)));
    let row = fields!(LineKey { order_id, line_no });
    let laws = [preserves_count(order_lines::table, CountOptions::default())];
    violation(base.assert_as(query, &row, &laws));

    let declared =
        foreign_key(order_lines::table, order_lines::order_id, orders::table, orders::order_id);
    base.with_axioms([declared]).unwrap().assert_as(query, &row, &laws).unwrap();
}

#[test]
fn parenthesized_joins_preserve_duplicate_matches_and_unmatched_rows() {
    #[derive(Queryable)]
    struct JoinedLine {
        order_id: i32,
        line_no: Option<i32>,
    }

    let verifier = Verifier::from_diesel((orders::table, order_lines::table)).unwrap();
    let left = orders::table
        .left_join(order_lines::table)
        .select((orders::order_id, order_lines::line_no.nullable()));
    let inner = orders::table
        .inner_join(order_lines::table)
        .select((orders::order_id, order_lines::line_no.nullable()));
    let row = fields!(JoinedLine { order_id, line_no });
    let laws = [unique(row.order_id), not_null(row.line_no)];
    let reports = verifier
        .verify_all([
            verifier.query_as(left, &row, &laws).unwrap().named("left"),
            verifier.query_as(inner, &row, &laws).unwrap().named("inner"),
        ])
        .unwrap();
    let [left, inner] = reports.as_slice() else { panic!("expected both joins") };
    assert!(left.results[0].violation.is_some());
    assert!(inner.results[0].violation.is_some());
    assert!(inner.results[1].violation.is_none());
    let sqlws_rs::ReportOutcome::Violated(sqlws_rs::ReportViolation::Rows {
        counterexample, ..
    }) = &left.results[1].outcome
    else {
        panic!("a left join must preserve an order without lines");
    };
    assert_eq!(counterexample.output.rows[0].cells[1], sqlws_rs::CellValue::Null);
    assert!(
        counterexample.inputs[&sqlws_rs::sql::TableName::public("order_lines")].rows.is_empty()
    );
}

#[test]
fn a_limit_needs_a_fixed_value() {
    let verifier = Verifier::from_diesel((orders::table,)).unwrap();
    let query = orders::table.select(orders::customer_id).order(orders::order_id).limit(1);
    let row = fields!(Customer { customer_id });
    let laws = [unique(row.customer_id)];
    let error = refusal(verifier.assert_as(query, &row, &laws)).to_string();
    assert!(error.contains("parameter $1 as a LIMIT count"), "{error}");
    verifier.assert_as(with_params(query, [Param::fixed(1)]), &row, &laws).unwrap();
    violation(verifier.assert_as(with_params(query, [Param::fixed(2)]), &row, &laws));
}

#[test]
fn a_schema_file_replaces_the_declared_constraints() {
    let query = orders::table.select(OrderRow::as_select());
    let row = fields!(OrderRow { order_id, customer_id });
    let laws = [unique(row.order_id)];
    Verifier::from_diesel((orders::table,)).unwrap().assert_as(query, &row, &laws).unwrap();

    let file = Schema::toml(FILE_WITHOUT_KEYS).with_names((orders::table,));
    let typed = Verifier::from_diesel(file).unwrap();
    let report = violation(typed.assert_as(query, &row, &laws));
    assert_eq!((report.schema_source, report.assumptions.len()), (Source::Schema, 0));
    let typed = typed.with_axioms([axioms::unique(orders::table, orders::order_id)]).unwrap();
    typed.assert_as(query, &row, &laws).unwrap();

    let named = Verifier::from_diesel(FILE_WITHOUT_KEYS)
        .unwrap()
        .with_axioms([axioms::unique("orders", "order_id")])
        .unwrap();
    named.assert_as(query, &row, &[unique(row.order_id)]).unwrap();
}

#[test]
fn fields_must_list_every_selected_column_in_order() {
    let verifier = Verifier::from_diesel((orders::table,)).unwrap();
    let query = orders::table.select(OrderRow::as_select());
    let row = fields!(OrderRow { customer_id, order_id });
    let swapped = refusal(verifier.assert_as(query, &row, &[unique(row.order_id)]));
    assert!(matches!(swapped, CheckError::Projection { .. }), "{swapped}");
    let row = fields!(OrderRow { order_id });
    let short = refusal(verifier.assert_as(query, &row, &[unique(row.order_id)]));
    assert!(matches!(short, CheckError::Width { expected: 1, actual: 2 }), "{short}");
}

#[test]
fn statements_outside_the_supported_sql_are_refused() {
    let verifier = Verifier::from_diesel((orders::table,)).unwrap();
    let row = fields!(OrderKey { order_id });
    let laws = [unique(row.order_id)];
    let keys = orders::table.select(orders::order_id);
    let any = keys.filter(orders::order_id.eq_any(vec![1, 2]));
    let delete = diesel::delete(orders::table).returning(orders::order_id);
    for (outcome, reason) in [
        (verifier.assert_as(any, &row, &laws), "unsupported expression"),
        (verifier.assert_as(delete, &row, &laws), "non-SELECT statement"),
    ] {
        let error = refusal(outcome).to_string();
        assert!(error.contains(reason), "{error}");
    }
}

trait NotALineKey<Overlap> {
    fn is_refused() -> bool {
        true
    }
}

impl<C> NotALineKey<()> for C {}

impl<C: InputColumn<Diesel, order_lines::table>> NotALineKey<u8> for C {}

#[test]
fn keys_of_another_table_and_plain_names_are_refused_at_compile_time() {
    assert!(<orders::order_id as NotALineKey<_>>::is_refused());
    assert!(<&str as NotALineKey<_>>::is_refused());
}
