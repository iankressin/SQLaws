use std::collections::BTreeMap;

use sqlws_laws::Relation;
use sqlws_laws::shared::logic::{TwoValued, all, any, eq, is_false, is_null, is_true, not, same};

use crate::fuzz::sql_render::render_sql;
use crate::oracle::{DuckDbSession, assert_bag_eq};
use crate::support::prelude::*;

const ROWS: [[Option<i128>; 2]; 5] =
    [[Some(1), Some(1)], [Some(1), Some(2)], [Some(1), None], [None, Some(1)], [None, None]];

fn cell(value: Option<i128>) -> CellValue {
    value.map_or(CellValue::Null, CellValue::Int)
}

fn rows_at(indices: &[usize]) -> TableInstance {
    let rows = indices
        .iter()
        .map(|&index| {
            let [a, b] = ROWS[index];
            row([cell(a), cell(b)])
        })
        .collect();
    table_rows(&["a", "b"], rows)
}

fn cases(relation: &Relation<'_>) -> Vec<(&'static str, TwoValued, &'static [usize])> {
    let a = relation.col(&ColumnName::new("a")).expect("t has a");
    let b = relation.col(&ColumnName::new("b")).expect("t has b");
    let a_eq_b = eq(a.clone(), b.clone());
    vec![
        ("same(a, b)", same(a.clone(), b.clone()), &[0, 4]),
        ("not(same(a, b))", not(same(a.clone(), b)), &[1, 2, 3]),
        ("is_true(eq(a, b))", is_true(a_eq_b.clone()), &[0]),
        ("not(is_true(eq(a, b)))", not(is_true(a_eq_b.clone())), &[1, 2, 3, 4]),
        ("is_false(eq(a, b))", is_false(a_eq_b), &[1]),
        ("is_null(a)", is_null(a), &[3, 4]),
        ("all([])", all([]), &[0, 1, 2, 3, 4]),
        ("any([])", any([]), &[]),
    ]
}

#[test]
fn predicates_are_two_valued_in_duckdb() {
    let catalog = tables(&[("t", "a int, b int")]);
    let t = TableName::public("t");
    let dataset = BTreeMap::from([(t.clone(), rows_at(&[0, 1, 2, 3, 4]))]);
    let relation = Relation::from_table(&catalog, &t).expect("t is in the catalog");
    let mut session = DuckDbSession::open().expect("DuckDB must open in memory");
    for (name, predicate, kept) in cases(&relation) {
        let plan = relation
            .clone()
            .filter(predicate)
            .unwrap_or_else(|err| panic!("`{name}` must filter t: {err:?}"))
            .into_plan();
        let sql = render_sql(&plan);
        let actual = session
            .execute_one(&sql, &catalog, &dataset)
            .unwrap_or_else(|err| panic!("DuckDB must run `{name}`: {err:?}\n{sql}"));
        assert_bag_eq(&rows_at(kept), &actual)
            .unwrap_or_else(|err| panic!("`{name}` must keep rows {kept:?}: {err:?}\n{sql}"));
    }
}
