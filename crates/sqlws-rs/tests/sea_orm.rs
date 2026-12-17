#![cfg(test)]
#![cfg(feature = "sea-orm")]

use std::marker::PhantomData;

use sea_orm::sea_query::{Asterisk, Expr, SimpleExpr};
use sea_orm::{
    ColumnTrait, EntityTrait, FromQueryResult, Insert, QueryFilter, QueryOrder, QuerySelect,
    Select, SelectModel, Selector,
};
use sqlws_rs::adapters::SeaOrm;
use sqlws_rs::axioms::{Interval, foreign_key, no_overlap};
use sqlws_rs::laws::{CountOptions, not_null, preserves_count, unique, unique_nulls_distinct};
use sqlws_rs::{
    CellValue, CheckError, Error, InputColumn, Param, Query, Report, Result, Schema, Source,
    UnmappedQuery, Verifier, fields, with_params,
};

pub mod order {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, Eq, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "orders")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub order_id: i64,
        #[sea_orm(column_name = "couponCode", unique)]
        pub coupon: Option<String>,
    }

    #[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(has_many = "super::payment::Entity")]
        Payment,
    }

    impl Related<super::payment::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Payment.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod payment {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, Eq, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "payments")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub payment_id: i64,
        pub order_id: i64,
    }

    #[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::order::Entity",
            from = "Column::OrderId",
            to = "super::order::Column::OrderId"
        )]
        Order,
    }

    impl Related<super::order::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Order.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod line_item {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, Eq, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "line_items")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub order_id: i64,
        #[sea_orm(primary_key, auto_increment = false)]
        pub product_id: i64,
    }

    #[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod price {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, Eq, PartialEq, DeriveEntityModel)]
    #[sea_orm(schema_name = "billing", table_name = "prices")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub price_id: i64,
        pub plan_id: i64,
        pub starts_at: i64,
        pub ends_at: i64,
    }

    #[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod place {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, Eq, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "places")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub place_id: i64,
        #[sea_orm(column_type = "custom(\"circle\")")]
        pub area: String,
    }

    #[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(FromQueryResult)]
struct OrderReport {
    order_id: i64,
    payment_count: i64,
}

fn order_report(counted: SimpleExpr) -> Select<order::Entity> {
    order::Entity::find()
        .select_only()
        .column(order::Column::OrderId)
        .column_as(counted, "payment_count")
        .left_join(payment::Entity)
        .group_by(order::Column::OrderId)
}

fn violation(result: Result<()>) -> Report {
    match result {
        Err(Error::Violated(report)) => *report,
        other => panic!("expected a counterexample, got {other:?}"),
    }
}

#[test]
fn the_order_report_needs_the_fixed_count_and_an_explicit_foreign_key() {
    let base = Verifier::from_sea_orm((order::Entity, payment::Entity)).unwrap();
    let keyed = base
        .with_axioms([foreign_key(
            payment::Entity,
            payment::Column::OrderId,
            order::Entity,
            order::Column::OrderId,
        )])
        .unwrap();
    let row = fields!(OrderReport { payment_count, order_id });
    let per_order = CountOptions::default()
        .output(row.payment_count)
        .by(payment::Column::OrderId, row.order_id);
    let laws = [unique(row.order_id), preserves_count(payment::Entity, per_order)];

    let counts_payments = || order_report(payment::Column::PaymentId.count());
    keyed.assert_as(counts_payments(), &row, &laws).unwrap();
    violation(keyed.assert_as(order_report(Expr::col(Asterisk).count()), &row, &laws));
    let orphaned = violation(base.assert_as(counts_payments(), &row, &laws));
    assert_eq!(orphaned.schema_source, Source::Adapter);
}

#[test]
fn a_model_selector_supplies_its_row_type_and_matches_the_explicit_mapping() {
    let verifier = Verifier::from_sea_orm((order::Entity, payment::Entity)).unwrap();
    let payments = || order_report(payment::Column::PaymentId.count());
    let every_row = || order_report(Expr::col(Asterisk).count());
    let typed = payments().into_model::<OrderReport>();
    let row = fields!(&typed, order_id, payment_count);
    let total = CountOptions::default().output(row.payment_count);
    let laws = [unique(row.order_id), preserves_count(payment::Entity, total)];
    let keyed = verifier
        .with_axioms([foreign_key(
            payment::Entity,
            payment::Column::OrderId,
            order::Entity,
            order::Column::OrderId,
        )])
        .unwrap();

    keyed.assert(typed, &laws).unwrap();
    for (query, passes) in [(payments(), true), (every_row(), false)] {
        let report = keyed.verify(query.clone().into_model::<OrderReport>(), &laws).unwrap();
        assert_eq!(report.passed(), passes, "{report}");
        assert_eq!(report, keyed.verify_as(query, &row, &laws).unwrap());
    }
}

#[test]
fn a_model_field_needs_its_exact_sql_label() {
    let verifier = Verifier::from_sea_orm((order::Entity,)).unwrap();
    let selected = || {
        let orders = order::Entity::find().select_only().column(order::Column::OrderId);
        orders.into_model::<OrderReport>()
    };
    let missing = fields!(&selected(), payment_count).payment_count;
    let renamed = fields!(&selected(), order_id => "id").order_id;
    for (key, expected) in
        [(missing, ("payment_count", "payment_count")), (renamed, ("order_id", "id"))]
    {
        let Err(Error::Check(error)) = verifier.assert(selected(), &[not_null(key)]) else {
            panic!("expected a missing label");
        };
        let CheckError::Projection { field, column, available } = *error else {
            panic!("expected a projection error: {error}");
        };
        assert_eq!((field.as_str(), column.as_str()), expected);
        assert_eq!(available, ["order_id"]);
    }
}

#[test]
fn a_model_selector_keeps_its_limit_symbolic_until_it_is_fixed() {
    let verifier = Verifier::from_sea_orm((payment::Entity,)).unwrap();
    let latest = || {
        let payments = payment::Entity::find().order_by_desc(payment::Column::PaymentId);
        payments.limit(1).into_model::<payment::Model>()
    };
    let sql = latest().render().unwrap().sql;
    assert!(sql.ends_with(r#"ORDER BY "payments"."payment_id" DESC LIMIT $1"#), "{sql}");

    let one = with_params(latest(), [Param::fixed(1)]);
    let row = fields!(&one, order_id);
    let laws = [unique(row.order_id)];
    assert!(matches!(verifier.assert(latest(), &laws), Err(Error::Check(_))));
    verifier.assert(one, &laws).unwrap();
    violation(verifier.assert(with_params(latest(), [Param::fixed(2)]), &laws));
}

#[test]
fn declared_keys_follow_sql_null_and_composite_rules() {
    let verifier = Verifier::from_sea_orm((order::Entity, line_item::Entity)).unwrap();
    let row = fields!(order::Model { coupon => "couponCode" });
    let coupons = || order::Entity::find().select_only().column(order::Column::Coupon);
    verifier.assert_as(coupons(), &row, &[unique_nulls_distinct(row.coupon)]).unwrap();
    violation(verifier.assert_as(coupons(), &row, &[unique(row.coupon)]));
    violation(verifier.assert_as(coupons(), &row, &[not_null(row.coupon)]));

    let row = fields!(line_item::Model { order_id, product_id });
    let both = [unique([row.order_id, row.product_id]), not_null(row.product_id)];
    verifier.assert_as(line_item::Entity::find(), &row, &both).unwrap();
    violation(verifier.assert_as(line_item::Entity::find(), &row, &[unique(row.order_id)]));
}

#[test]
fn bound_values_stay_symbolic_until_an_override_fixes_them() {
    let query = || line_item::Entity::find().filter(line_item::Column::ProductId.eq(42));
    let statement = UnmappedQuery::<SeaOrm>::render_unmapped(query()).unwrap();
    assert_eq!(
        statement.sql,
        r#"SELECT "line_items"."order_id", "line_items"."product_id" FROM "line_items" WHERE "line_items"."product_id" = $1"#
    );

    let verifier = Verifier::from_sea_orm((line_item::Entity,)).unwrap();
    let row = fields!(line_item::Model { order_id });
    verifier.assert_as(query(), &row, &[unique(row.order_id)]).unwrap();

    let every_row = [preserves_count(line_item::Entity, CountOptions::default())];
    let symbolic = violation(verifier.assert_as(query(), &row, &every_row));
    let scoped = with_params(query(), [Param::fixed(42)]);
    let fixed = violation(verifier.assert_as(scoped, &row, &every_row));
    for (report, expected) in [(symbolic, None), (fixed, Some(CellValue::Int(42)))] {
        let [parameter] = report.parameters.as_slice() else { panic!("expected one parameter") };
        assert_eq!(parameter.fixed, expected);
    }
}

#[test]
fn a_qualified_entity_accepts_native_interval_keys() {
    use price::Column as Price;

    let base = Verifier::from_sea_orm((price::Entity,)).unwrap();
    let period = Interval::new(Price::StartsAt, Price::EndsAt).by(Price::PlanId);
    let billing = base.with_axioms([no_overlap(price::Entity, period)]).unwrap();
    let active = || {
        let query =
            price::Entity::find().filter(Price::StartsAt.lte(10)).filter(Price::EndsAt.gt(10));
        with_params(query, [Param::fixed(10), Param::fixed(10)])
    };
    let row = fields!(price::Model { plan_id });
    billing.assert_as(active(), &row, &[unique(row.plan_id)]).unwrap();
    violation(base.assert_as(active(), &row, &[unique(row.plan_id)]));
}

#[test]
fn a_schema_file_replaces_every_entity_constraint() {
    const FILE: &str = r#"tables = [{ name = "orders", columns = [
        { name = "order_id", type = "int", nullable = false }
    ] }]"#;
    let orders = || order::Entity::find().select_only().column(order::Column::OrderId);
    let row = fields!(order::Model { order_id });
    let native = Verifier::from_sea_orm((order::Entity,)).unwrap();
    native.assert_as(orders(), &row, &[unique(row.order_id)]).unwrap();

    let named = Verifier::from_sea_orm(Schema::toml(FILE).with_names((order::Entity,))).unwrap();
    let per_order = CountOptions::default().by(order::Column::OrderId, row.order_id);
    named.assert_as(orders(), &row, &[preserves_count(order::Entity, per_order)]).unwrap();
    let report = violation(named.assert_as(orders(), &row, &[unique(row.order_id)]));
    assert_eq!(report.schema_source, Source::Schema);

    let plain = Verifier::from_sea_orm(FILE).unwrap();
    let per_order = CountOptions::default().by("order_id", row.order_id);
    plain.assert_as(orders(), &row, &[preserves_count("orders", per_order)]).unwrap();
}

#[test]
fn an_unmodeled_column_type_asks_for_a_schema_file() {
    let Err(CheckError::Render(message)) = Verifier::from_sea_orm((place::Entity,)) else {
        panic!("a custom type has no known equality");
    };
    assert_eq!(
        message,
        "column `area` of table `public.places` has a type that sqlws cannot model; \
         load the tables from a schema file with Schema::toml"
    );
    let file = r#"tables = [{ name = "places", columns = [{ name = "place_id", type = "int" }] }]"#;
    assert!(Verifier::from_sea_orm(Schema::toml(file).with_names((place::Entity,))).is_ok());
}

trait Refused<Use, Overlap> {
    fn is_refused() -> bool {
        true
    }
}

struct PaymentColumn;
struct CallerMapping;
struct Returning<R>(PhantomData<R>);

impl<T, Use> Refused<Use, ()> for T {}

impl<C: InputColumn<SeaOrm, payment::Entity>> Refused<PaymentColumn, u8> for C {}

impl<Q: UnmappedQuery<SeaOrm>> Refused<CallerMapping, u8> for Q {}

impl<R, Q: Query<Adapter = SeaOrm, Row = R>> Refused<Returning<R>, u8> for Q {}

#[test]
fn mismatched_keys_rows_and_statements_are_refused_at_compile_time() {
    type Typed = Selector<SelectModel<OrderReport>>;

    assert!(<order::Column as Refused<PaymentColumn, _>>::is_refused());
    assert!(<&str as Refused<PaymentColumn, _>>::is_refused());
    assert!(<Typed as Refused<Returning<order::Model>, _>>::is_refused());
    assert!(<Typed as Refused<CallerMapping, _>>::is_refused());
    assert!(<Select<order::Entity> as Refused<Returning<order::Model>, _>>::is_refused());
    assert!(<Insert<payment::ActiveModel> as Refused<CallerMapping, _>>::is_refused());
}
