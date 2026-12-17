#![cfg(all(test, feature = "schema"))]

use sqlws::axioms::foreign_key;
use sqlws::laws::{CountOptions, preserves_count, unique};
use sqlws::sql::column;
use sqlws::{ColumnName, InputColumn, RelationName, SchemaName, Table, Verifier};

mod db {
    sqlws::schema!("tests/fixtures/schemas/schema.toml");
}

mod two_schemas {
    sqlws::schema!("tests/fixtures/sql/qualified_names/multipart_search_path_orders.toml");
}

const REPORT: &str = "SELECT o.order_id, COUNT(*) AS payment_count
    FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id GROUP BY o.order_id";

#[test]
fn typed_keys_and_string_names_give_equal_reports() {
    let typed = Verifier::from_schema(db::SCHEMA)
        .unwrap()
        .with_axioms([foreign_key(
            db::payments::TABLE,
            db::payments::ORDER_ID,
            db::orders::TABLE,
            db::orders::ORDER_ID,
        )])
        .unwrap();
    let named = Verifier::from_toml(include_str!("fixtures/schemas/schema.toml"))
        .unwrap()
        .with_axioms([foreign_key("payments", "order_id", "orders", "order_id")])
        .unwrap();

    let fixed = REPORT.replace("COUNT(*)", "COUNT(p.order_id)");
    for (sql, passes) in [(REPORT, false), (fixed.as_str(), true)] {
        let per_order = CountOptions::default()
            .output(column("payment_count"))
            .by(db::payments::ORDER_ID, column("order_id"));
        let laws = [unique(column("order_id")), preserves_count(db::payments::TABLE, per_order)];
        let report = typed.verify(sql, &laws).unwrap();
        assert_eq!(report.passed(), passes, "{report}");

        let per_order = CountOptions::default()
            .output(column("payment_count"))
            .by("order_id", column("order_id"));
        let laws = [unique(column("order_id")), preserves_count("payments", per_order)];
        assert_eq!(report, named.verify(sql, &laws).unwrap());
    }
}

#[test]
fn same_named_tables_resolve_to_their_own_schema_whatever_the_search_path() {
    use two_schemas::{billing, orders};

    let name = RelationName::new("orders");
    assert_eq!(orders::TABLE.relation(), (Some(SchemaName::public()), name.clone()));
    assert_eq!(billing::orders::TABLE.relation(), (Some(SchemaName::new("billing")), name));
    assert_eq!(orders::PUBLIC_CODE.name(), ColumnName::new("public_code"));
    assert_eq!(billing::orders::BILLING_CODE.name(), ColumnName::new("billing_code"));

    let verifier = Verifier::from_schema(two_schemas::SCHEMA).unwrap();
    let sql = "SELECT id FROM public.orders";
    let public = preserves_count(orders::TABLE, CountOptions::default());
    let billing = preserves_count(billing::orders::TABLE, CountOptions::default());
    let verdicts =
        [verifier.verify(sql, &[public]).unwrap(), verifier.verify(sql, &[billing]).unwrap()];
    assert_eq!(verdicts.map(|report| report.passed()), [true, false]);
}

trait NotAPaymentsKey<Overlap> {
    fn is_refused() -> bool {
        true
    }
}

impl<C> NotAPaymentsKey<()> for C {}

impl<C: InputColumn<db::Inputs, db::payments::Table>> NotAPaymentsKey<u8> for C {}

#[test]
fn a_column_key_of_another_table_is_refused_at_compile_time() {
    assert!(<db::orders::Column as NotAPaymentsKey<_>>::is_refused());
}
