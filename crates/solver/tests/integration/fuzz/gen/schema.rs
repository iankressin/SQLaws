use std::collections::BTreeSet;

use proptest::option::of;
use proptest::prelude::{BoxedStrategy, Just, Strategy, any};
use proptest::prop_oneof;
use proptest::sample::subsequence;
use sqlws_ir::{
    Catalog, ColumnDef, ColumnName, ColumnType, LawName, NumericTypmod, RelationalExpression,
    SqlType, TableName, TableSchema,
};
use sqlws_laws::{
    Call, Form, Forms, LawError, Param, Relation, Site, Value, as_axiom, bind, candidates, forms,
    names, params,
};

use super::dedup_ordered;
use crate::law_checks::duck::duckdb_judges;
use crate::support::dsl::catalog;
use crate::support::host::CatalogHost;

const MAX_FUZZ_NUMERIC_PRECISION: i16 = 12;
const MAX_DRAWN_LAWS: usize = 2;
const MAX_DRAWN_AXIOMS: usize = 3;

#[derive(Clone, Debug)]
pub(super) struct JoinSetup {
    pub(super) catalog: Catalog,
    pub(super) right_table: TableName,
}

fn sql_type_strategy() -> BoxedStrategy<SqlType> {
    prop_oneof![
        2 => Just(SqlType::Int),
        2 => Just(SqlType::Bool),
        2 => Just(SqlType::Text),
        1 => Just(SqlType::Date),
        1 => Just(SqlType::Timestamp),
        1 => Just(SqlType::TimestampTz),
        1 => Just(SqlType::Opaque),
    ]
    .boxed()
}

fn column_type_strategy() -> BoxedStrategy<(SqlType, Option<NumericTypmod>)> {
    let numeric = of(numeric_typmod_strategy()).prop_map(|typmod| (SqlType::Numeric, typmod));
    prop_oneof![
        9 => sql_type_strategy().prop_map(|ty| (ty, None)),
        3 => numeric,
    ]
    .boxed()
}

fn numeric_typmod_strategy() -> BoxedStrategy<NumericTypmod> {
    (1_i16..=MAX_FUZZ_NUMERIC_PRECISION)
        .prop_flat_map(|precision| (Just(precision), 0..=precision))
        .prop_filter_map("valid numeric typmod", |(precision, scale)| {
            NumericTypmod::new(u16::try_from(precision).ok()?, scale).ok()
        })
        .boxed()
}

fn column_def_strategy(
    name: &'static str,
    fixed_type: Option<SqlType>,
) -> BoxedStrategy<ColumnDef> {
    let column_type = match fixed_type {
        Some(ty) => Just((ty, None)).boxed(),
        None => column_type_strategy(),
    };
    (column_type, any::<bool>())
        .prop_map(move |((sql, typmod), nullable)| ColumnDef {
            name: ColumnName::new(name),
            ty: ColumnType { sql, typmod, collation: None },
            nullable,
        })
        .boxed()
}

fn table_schema_strategy(
    table_name: &'static str,
    second_col: &'static str,
    third_col: &'static str,
) -> BoxedStrategy<(TableName, TableSchema)> {
    (
        column_def_strategy("c0", Some(SqlType::Int)),
        column_def_strategy(second_col, None),
        of(column_def_strategy(third_col, None)),
    )
        .prop_map(move |(col0, col1, col2)| {
            let mut columns = vec![col0, col1];
            if let Some(extra) = col2 {
                columns.push(extra);
            }
            (TableName::public(table_name), TableSchema { columns })
        })
        .boxed()
}

pub(super) fn single_table_catalog_strategy() -> BoxedStrategy<Catalog> {
    table_schema_strategy("t0", "c1", "c2").prop_map(|t0| catalog(vec![t0])).boxed()
}

pub(super) fn join_setup_strategy() -> BoxedStrategy<JoinSetup> {
    let two_table =
        (table_schema_strategy("t0", "c1", "c2"), table_schema_strategy("t1", "d1", "d2"))
            .prop_map(|(t0, t1)| JoinSetup {
                catalog: catalog(vec![t0, t1]),
                right_table: TableName::public("t1"),
            });
    let self_join = single_table_catalog_strategy()
        .prop_map(|catalog| JoinSetup { catalog, right_table: TableName::public("t0") });
    prop_oneof![3 => two_table, 1 => self_join].boxed()
}

pub(super) fn axiom_draw_strategy(catalog: &Catalog) -> BoxedStrategy<Vec<Call>> {
    let offered = axiom_candidates(catalog);
    let most = offered.len().min(MAX_DRAWN_AXIOMS);
    subsequence(offered, 0..=most).boxed()
}

pub(super) fn law_draw_strategy(
    catalog: &Catalog,
    plan: &RelationalExpression,
) -> BoxedStrategy<Vec<Call>> {
    let offered = law_candidates(catalog, plan);
    let most = offered.len().min(MAX_DRAWN_LAWS);
    subsequence(offered, 1..=most).boxed()
}

pub(crate) fn law_candidates(catalog: &Catalog, plan: &RelationalExpression) -> Vec<Call> {
    let host = CatalogHost { catalog };
    let query = Relation::from_plan(catalog, plan.clone()).unwrap_or_else(|err| {
        panic!("the fuzz plan must lower to a relation: {err:?}\nplan: {plan:#?}\ncatalog: {catalog:#?}")
    });
    let site = Site { subject: &query, host: &host, form: Form::Law };
    site_candidates(catalog, &site, Call::clone)
}

pub(crate) fn axiom_candidates(catalog: &Catalog) -> Vec<Call> {
    let host = CatalogHost { catalog };
    let mut calls = Vec::new();
    for table in catalog.tables.keys() {
        let subject = Relation::from_table(catalog, table).unwrap_or_else(|err| {
            panic!("`{table}` must be a relation: {err:?}\ncatalog: {catalog:#?}")
        });
        let site = Site { subject: &subject, host: &host, form: Form::Axiom };
        calls.extend(site_candidates(catalog, &site, |call| on_table(call, table)));
    }
    calls
}

fn on_table(call: &Call, table: &TableName) -> Call {
    as_axiom(call, table)
        .unwrap_or_else(|err| panic!("{call:?} must turn into an axiom on {table}: {err:?}"))
}

fn site_candidates(catalog: &Catalog, site: &Site<'_>, place: impl Fn(&Call) -> Call) -> Vec<Call> {
    let mut calls = Vec::new();
    let mut known_to_bind = BTreeSet::new();
    let judged = names().into_iter().filter(duckdb_judges);
    for law in judged.filter(|law| law_forms(law).has(site.form)) {
        let offered = candidates(&law, site)
            .unwrap_or_else(|err| panic!("`{law}` offers candidates: {err:?}"));
        calls.extend(offered.iter().map(&place));
        for flagged in offered.iter().flat_map(|call| flag_copies(&law, call)) {
            let flagged = place(&flagged);
            let bound = bind(&flagged, site);
            if matches!(bound, Err(LawError::FilteredRefused { .. })) {
                continue;
            }
            if bound.is_ok() {
                known_to_bind.insert(flagged.clone());
            }
            calls.push(flagged);
        }
    }
    let calls = dedup_ordered(calls);
    for call in calls.iter().filter(|call| !known_to_bind.contains(*call)) {
        assert_binds(catalog, site, call);
    }
    calls
}

fn assert_binds(catalog: &Catalog, site: &Site<'_>, call: &Call) {
    if let Err(err) = bind(call, site) {
        panic!(
            "the registry offers {call:?} in {} form, which does not bind: {err:?}\nsubject: {:#?}\ncatalog: {catalog:#?}",
            site.form,
            site.subject.plan(),
        );
    }
}

fn law_forms(law: &LawName) -> Forms {
    forms(law).unwrap_or_else(|err| panic!("`{law}` has forms: {err:?}"))
}

fn flag_copies(law: &LawName, call: &Call) -> Vec<Call> {
    let law_params = params(law).unwrap_or_else(|err| panic!("`{law}` has params: {err:?}"));
    law_params
        .options
        .iter()
        .filter_map(flag_field)
        .map(|field| call.clone().with(field, Value::Flag(true)))
        .collect()
}

const fn flag_field(param: &Param) -> Option<&'static str> {
    match *param {
        Param::Flag(field) => Some(field),
        Param::Table { .. }
        | Param::TableColumn { .. }
        | Param::Column(_)
        | Param::Columns(_)
        | Param::KeyMap(_)
        | Param::Arrow(..)
        | Param::OptionalArrow(..) => None,
    }
}
