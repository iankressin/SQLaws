use std::collections::BTreeSet;

use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, BinaryOp, ColumnName, ColumnRef, Date, IrError, JoinKind,
    Literal, OutputColumn, ProjectionItem, RelationName, RelationalExpression, ScalarExpression,
    SqlType, TableName, Timestamp,
};

use crate::error::SolverError;
use crate::sym::{SymInputs, SymTable, SymVal};
use crate::test_support::{
    assert_numeric_eq, binary, bool_val, civil_date, civil_timestamp, col_meta, col_meta_qualified,
    column, date_val, eval_z3_bool, eval_z3_int, int_val, numeric_val, qref, scan, sym_row,
    sym_table, sym_table_with_scopes, text_val, timestamp_val, timestamptz_val, uref,
};
use crate::text_domain::TextDomain;

use super::aggregate::encode_aggregate;
use super::{encode_distinct, encode_rel};

fn assert_sum_rejected(table: &SymTable, columns: &[&str]) {
    for column in columns {
        let sum = [agg(AggFunc::Sum, uref(column), "s")];
        let error = encode_aggregate(table, &[], &sum).err();
        let rejected =
            matches!(error, Some(SolverError::Ir(IrError::UnsupportedAggregateArgument { .. })));
        assert!(rejected, "SUM({column}) must be rejected, got {error:?}");
    }
}

fn schema_of(table: &SymTable) -> Vec<OutputColumn> {
    let column = |col: &OutputColumn| OutputColumn { nullable: true, ..col.clone() };
    table.schema.columns.iter().map(column).collect()
}

fn visible(table: &SymTable) -> Vec<bool> {
    table.rows.iter().map(|row| eval_z3_bool(&row.present)).collect()
}

fn assert_int_val(val: &SymVal, expected: Option<i64>) {
    let sym = val.as_int().expect("expected SymVal::Int");
    assert_eq!(eval_z3_bool(&sym.is_null), expected.is_none());
    if let Some(v) = expected {
        assert_eq!(eval_z3_int(&sym.val), v);
    }
}

fn assert_ints(vals: &[SymVal], expected: &[Option<i64>]) {
    assert_eq!(vals.len(), expected.len());
    for (val, &want) in vals.iter().zip(expected) {
        assert_int_val(val, want);
    }
}

fn assert_numeric_val(val: &SymVal, expected: Option<&str>) {
    let sym = val.as_numeric().expect("expected SymVal::Numeric");
    assert_eq!(eval_z3_bool(&sym.is_null), expected.is_none());
    if let Some(text) = expected {
        assert_numeric_eq(&sym.val, text);
    }
}

fn assert_typed_nulls(vals: &[SymVal], types: &[SqlType]) {
    let actual: Vec<SqlType> = vals.iter().map(SymVal::sql_type).collect();
    assert_eq!(actual, types);
    assert!(vals.iter().all(|val| eval_z3_bool(val.is_null())));
}

fn agg(func: AggFunc, column: ColumnRef, alias: &str) -> AggregateExpression {
    AggregateExpression { op: AggOp::of(func, column), alias: ColumnName::new(alias) }
}

fn agg_distinct(func: AggFunc, column: ColumnRef, alias: &str) -> AggregateExpression {
    AggregateExpression { op: AggOp::distinct(func, column), alias: ColumnName::new(alias) }
}

fn count_star(alias: &str) -> AggregateExpression {
    AggregateExpression { op: AggOp::count_star(), alias: ColumnName::new(alias) }
}

fn col(col_ref: ColumnRef) -> ScalarExpression {
    ScalarExpression::Column(col_ref)
}

fn eq(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    binary(BinaryOp::Eq, left, right)
}

const TEMPORAL: [(&str, SqlType); 3] =
    [("d", SqlType::Date), ("ts", SqlType::Timestamp), ("tz", SqlType::TimestampTz)];

fn columns(qualifier: Option<&str>, columns: &[(&str, SqlType)]) -> Vec<OutputColumn> {
    columns.iter().map(|&(name, ty)| col_meta(qualifier, name, ty)).collect()
}

fn join(
    kind: JoinKind,
    left: RelationalExpression,
    right: RelationalExpression,
    on: ScalarExpression,
) -> RelationalExpression {
    RelationalExpression::Join { kind, left: Box::new(left), right: Box::new(right), on }
}

fn project(
    input: RelationalExpression,
    items: Vec<(ScalarExpression, &str)>,
) -> RelationalExpression {
    let item = |(expr, alias): (_, &str)| ProjectionItem { expr, alias: ColumnName::new(alias) };
    RelationalExpression::Project {
        input: Box::new(input),
        items: items.into_iter().map(item).collect(),
    }
}

fn select_column(
    input: RelationalExpression,
    col_ref: ColumnRef,
    alias: &str,
) -> RelationalExpression {
    project(input, vec![(col(col_ref), alias)])
}

fn encode(plan: &RelationalExpression, inputs: &SymInputs) -> Result<SymTable, SolverError> {
    encode_rel(plan, inputs, &TextDomain::from_plan(plan))
}

fn bool_literal(value: bool) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Bool(value))
}

#[test]
fn left_join_with_an_empty_right_table_null_pads_right_columns_with_their_own_types() {
    let orders = sym_table(
        vec![col_meta(Some("orders"), "id", SqlType::Int)],
        vec![sym_row(true, vec![int_val(Some(10))]), sym_row(false, vec![int_val(Some(20))])],
    );
    let key_match = eq(col(qref("orders", "id")), col(qref("payments", "order_id")));
    for (right, on) in [
        ([("order_id", SqlType::Int), ("paid", SqlType::Bool), ("note", SqlType::Text)], key_match),
        (TEMPORAL, bool_literal(true)),
    ] {
        let right_schema = columns(Some("payments"), &right);
        let inputs = SymInputs::from([
            (TableName::public("orders"), orders.clone()),
            (TableName::public("payments"), sym_table(right_schema.clone(), Vec::new())),
        ]);
        let plan = join(JoinKind::Left, scan("orders"), scan("payments"), on);
        let out = encode(&plan, &inputs).expect("left join must encode");
        let mut expected_schema = vec![col_meta(Some("orders"), "id", SqlType::Int)];
        expected_schema.extend(right_schema);
        assert_eq!(schema_of(&out), expected_schema);
        assert_eq!(visible(&out), [true, false]);
        assert_int_val(&out.rows[0].vals[0], Some(10));
        assert_typed_nulls(&out.rows[0].vals[1..], &right.map(|(_, ty)| ty));
    }
}

#[test]
fn distinct_handles_empty_nulls_duplicates_and_absent_rows() {
    let schema = vec![col_meta(Some("t"), "k", SqlType::Int)];
    let empty = encode_distinct(&sym_table(schema.clone(), Vec::new())).expect("empty");
    assert!(empty.rows.is_empty());
    assert_eq!(schema_of(&empty), schema);

    let rows = [(false, Some(1)), (true, Some(1)), (true, Some(1)), (true, None), (true, None)]
        .map(|(present, k)| sym_row(present, vec![int_val(k)]));
    let out = encode_distinct(&sym_table(schema, rows.into())).expect("distinct must encode");
    assert_eq!(visible(&out), [false, true, false, true, false]);
    assert_eq!(schema_of(&out)[0].qualifier, Some(TableName::public("t").qualifier()));
}

#[test]
fn ungrouped_aggregate_handles_empty_and_all_null_tables() {
    let aggs = [
        count_star("cnt_all"),
        agg(AggFunc::Count, uref("v"), "cnt_v"),
        agg(AggFunc::Sum, uref("v"), "sum_v"),
    ];
    let all_null =
        vec![sym_row(true, vec![int_val(None)]), sym_row(false, vec![int_val(Some(99))])];
    for (rows, expected) in
        [(Vec::new(), [Some(0), Some(0), None]), (all_null, [Some(1), Some(0), None])]
    {
        let table = sym_table(vec![col_meta(None, "v", SqlType::Int)], rows);
        let out = encode_aggregate(&table, &[], &aggs).expect("ungrouped aggregate");
        assert_eq!(visible(&out), [true]);
        assert_ints(&out.rows[0].vals, &expected);
    }
}

#[test]
fn grouped_aggregate_handles_empty_null_keys_duplicates_and_metadata() {
    let schema = columns(Some("orders"), &[("k", SqlType::Int), ("amt", SqlType::Int)]);
    let group_by = [qref("orders", "k")];
    let aggs = [
        count_star("cnt_all"),
        agg(AggFunc::Count, qref("orders", "amt"), "cnt_amt"),
        agg(AggFunc::Sum, qref("orders", "amt"), "sum_amt"),
    ];
    let empty = sym_table(schema.clone(), Vec::new());
    let empty_out = encode_aggregate(&empty, &group_by, &aggs).expect("empty grouped agg");
    assert!(empty_out.rows.is_empty());
    assert_eq!(empty_out.schema.columns.len(), 4);

    let rows = [(Some(10), Some(5)), (Some(10), Some(5)), (None, None), (None, Some(7))]
        .map(|(k, amt)| sym_row(true, vec![int_val(k), int_val(amt)]));
    let out = encode_aggregate(&sym_table(schema, rows.into()), &group_by, &aggs).expect("grouped");
    assert_eq!(visible(&out), [true, false, true, false]);
    assert_eq!(schema_of(&out)[0], col_meta(Some("orders"), "k", SqlType::Int));
    assert_eq!(schema_of(&out)[1], col_meta(None, "cnt_all", SqlType::Int));
    assert_ints(&out.rows[0].vals, &[Some(10), Some(2), Some(2), Some(10)]);
    assert_ints(&out.rows[2].vals, &[None, Some(2), Some(1), Some(7)]);
}

#[test]
fn group_only_aggregate_and_sum_type_mismatch() {
    let schema = vec![
        col_meta(Some("t"), "k", SqlType::Int),
        col_meta(None, "flag", SqlType::Bool),
        col_meta(None, "label", SqlType::Text),
    ];
    let rows = [(true, 0), (false, 1)].map(|(flag, label)| {
        sym_row(true, vec![int_val(Some(1)), bool_val(Some(flag)), text_val(Some(label))])
    });
    let table = sym_table(schema, rows.into());
    let group_only = encode_aggregate(&table, &[qref("t", "k")], &[])
        .expect("group-only aggregate must succeed");
    assert_eq!(visible(&group_only), [true, false]);
    assert_eq!(schema_of(&group_only), vec![col_meta(Some("t"), "k", SqlType::Int)]);
    assert_sum_rejected(&table, &["flag", "label"]);
}

fn assert_one_row_per_key(
    table: &SymTable,
    key: ColumnRef,
    aggregate: AggregateExpression,
    expected: &[bool],
) -> SymTable {
    let distinct = encode_distinct(table).expect("distinct must encode");
    assert_eq!(visible(&distinct), expected);
    let grouped = encode_aggregate(table, &[key], &[aggregate]).expect("group by must encode");
    assert_eq!(visible(&grouped), expected);
    grouped
}

#[test]
fn distinct_and_group_by_treat_equal_and_null_temporal_values_as_one_key() {
    let (day, instant) = (civil_date(2026, 11, 1), civil_timestamp(2026, 11, 1, 12));
    let known_day = [date_val(Some(day)), timestamp_val(Some(instant)), timestamptz_val(None)];
    let null_day = [date_val(None), timestamp_val(None), timestamptz_val(Some(instant))];
    let infinities = [
        date_val(Some(Date::INFINITY)),
        timestamp_val(Some(Timestamp::NEG_INFINITY)),
        timestamptz_val(Some(Timestamp::INFINITY)),
    ];
    let rows = [&known_day, &known_day, &null_day, &null_day, &infinities]
        .map(|vals| sym_row(true, vals.to_vec()));
    let table = sym_table(columns(Some("t"), &TEMPORAL), rows.into());
    let count_ts = agg(AggFunc::Count, qref("t", "ts"), "n");
    let grouped =
        assert_one_row_per_key(&table, qref("t", "d"), count_ts, &[true, false, true, false, true]);
    assert_eq!(schema_of(&grouped)[0], col_meta(Some("t"), "d", SqlType::Date));
    assert_int_val(&grouped.rows[0].vals[1], Some(2));
    assert_int_val(&grouped.rows[2].vals[1], Some(0));
    assert_sum_rejected(&table, &["d", "ts", "tz"]);
}

fn typed_null(ty: SqlType, alias: &str) -> (ScalarExpression, &str) {
    (ScalarExpression::Literal(Literal::TypedNull(ty)), alias)
}

fn single_column_inputs(presences: &[bool]) -> SymInputs {
    let rows = presences.iter().map(|&present| sym_row(present, vec![int_val(Some(7))])).collect();
    let table = sym_table(vec![col_meta(Some("t"), "id", SqlType::Int)], rows);
    SymInputs::from([(TableName::public("t"), table)])
}

#[test]
fn projected_typed_nulls_keep_their_types_and_untyped_null_defaults_to_text() {
    let typed = [[("i", SqlType::Int), ("b", SqlType::Bool), ("s", SqlType::Text)], TEMPORAL];
    let mut items: Vec<_> =
        typed.iter().flatten().map(|&(alias, ty)| typed_null(ty, alias)).collect();
    items.push((ScalarExpression::Literal(Literal::Null), "untyped"));
    let plan = project(scan("t"), items);
    let mut expected_types: Vec<SqlType> = typed.iter().flatten().map(|&(_, ty)| ty).collect();
    expected_types.push(SqlType::Text);

    for presences in [&[][..], &[true, true, false][..]] {
        let out = encode(&plan, &single_column_inputs(presences)).expect("project");
        let schema_types: Vec<SqlType> =
            out.schema.columns.iter().map(|meta| meta.ty.sql).collect();
        assert_eq!(schema_types, expected_types);
        assert!(out.schema.columns.iter().all(|meta| meta.qualifier.is_none()));
        assert_eq!(out.rows.len(), presences.len());
        for row in &out.rows {
            assert_typed_nulls(&row.vals, &expected_types);
        }
    }
}

#[test]
fn distinct_and_group_by_collapse_a_typed_null_column_into_one_row() {
    let projected = project(scan("t"), vec![typed_null(SqlType::Date, "d")]);
    let distinct = RelationalExpression::Distinct { input: Box::new(projected.clone()) };
    let grouped = RelationalExpression::Aggregate {
        input: Box::new(projected),
        group_by: vec![uref("d")],
        aggregates: vec![count_star("n"), agg(AggFunc::Count, uref("d"), "c")],
    };
    let duplicates = single_column_inputs(&[true, true, false, true]);

    let out = encode(&distinct, &duplicates).expect("distinct");
    assert_eq!(visible(&out), [true, false, false, false]);
    assert_eq!(schema_of(&out), vec![col_meta(None, "d", SqlType::Date)]);

    let out = encode(&grouped, &duplicates).expect("group by");
    assert_eq!(visible(&out), [true, false, false, false]);
    assert_eq!(schema_of(&out)[0], col_meta(None, "d", SqlType::Date));
    assert_typed_nulls(&out.rows[0].vals[..1], &[SqlType::Date]);
    assert_ints(&out.rows[0].vals[1..], &[Some(3), Some(0)]);

    let empty = single_column_inputs(&[]);
    assert!(encode(&distinct, &empty).expect("empty distinct").rows.is_empty());
    assert!(encode(&grouped, &empty).expect("empty group by").rows.is_empty());
}

fn orders_in(schema: &str) -> TableName {
    TableName::qualified(schema, "orders")
}

fn one_row_orders(schema: &str, column: Option<&str>) -> SymTable {
    let qualifier = orders_in(schema).qualifier();
    let int_column = |name| col_meta_qualified(Some(qualifier.clone()), name, SqlType::Int);
    let columns: Vec<OutputColumn> = column.map(int_column).into_iter().collect();
    let vals = columns.iter().map(|_| int_val(Some(7))).collect();
    sym_table_with_scopes(columns, BTreeSet::from([qualifier]), vec![sym_row(true, vals)])
}

fn two_schema_orders_inputs(left_col: &str, right_col: Option<&str>) -> SymInputs {
    SymInputs::from([
        (orders_in("s1"), one_row_orders("s1", Some(left_col))),
        (orders_in("s2"), one_row_orders("s2", right_col)),
    ])
}

fn join_both_orders(on: ScalarExpression) -> RelationalExpression {
    let scan = |schema| RelationalExpression::Scan { table: orders_in(schema), alias: None };
    join(JoinKind::Inner, scan("s1"), scan("s2"), on)
}

fn bare_orders(name: &str) -> ColumnRef {
    ColumnRef::qualified(RelationName::new("orders"), ColumnName::new(name))
}

fn assert_ambiguous_orders(plan: &RelationalExpression, inputs: &SymInputs, context: &str) {
    let err = encode(plan, inputs).expect_err(context);
    assert_eq!(err, SolverError::Ir(IrError::AmbiguousTable(RelationName::new("orders"))));
}

fn assert_scopes_dropped_and_seven(plan: &RelationalExpression, inputs: &SymInputs) {
    let out = encode(plan, inputs).expect("3-part ok");
    assert!(out.schema.scopes.is_empty());
    assert_int_val(&out.rows[0].vals[0], Some(7));
}

#[test]
fn empty_column_table_join_tracks_scopes_for_ambiguity() {
    let inputs = two_schema_orders_inputs("only_s1", None);
    let join = join_both_orders(bool_literal(true));
    let ambiguous_on = join_both_orders(eq(
        col(bare_orders("only_s1")),
        ScalarExpression::Literal(Literal::Int(7)),
    ));

    let ambiguous = select_column(join.clone(), bare_orders("only_s1"), "v");
    let in_scope = "bare orders ref must be ambiguous when empty s2.orders is in scope";
    assert_ambiguous_orders(&ambiguous, &inputs, in_scope);
    let on_clause = "ON clause must also detect ambiguous bare orders ref";
    assert_ambiguous_orders(&ambiguous_on, &inputs, on_clause);
    let exact = ColumnRef::qualified(orders_in("s1"), ColumnName::new("only_s1"));
    assert_scopes_dropped_and_seven(&select_column(join, exact, "v"), &inputs);
}

#[test]
fn aggregate_preserves_input_scopes_for_post_aggregate_project() {
    let inputs = two_schema_orders_inputs("id", Some("id"));
    let s1_id = ColumnRef::qualified(orders_in("s1"), ColumnName::new("id"));
    let s2_id = ColumnRef::qualified(orders_in("s2"), ColumnName::new("id"));
    let join = join_both_orders(eq(col(s1_id.clone()), col(s2_id)));
    let aggregate = |group_by| RelationalExpression::Aggregate {
        input: Box::new(join.clone()),
        group_by,
        aggregates: vec![count_star("cnt")],
    };
    let grouped = aggregate(vec![s1_id.clone()]);
    let expected_scopes =
        BTreeSet::from([orders_in("s1").qualifier(), orders_in("s2").qualifier()]);
    for plan in [&grouped, &aggregate(Vec::new())] {
        assert_eq!(encode(plan, &inputs).expect("aggregate").schema.scopes, expected_scopes);
    }

    let ambiguous = select_column(grouped.clone(), bare_orders("id"), "id");
    let context = "post-aggregate Project must reject ambiguous bare orders.id";
    assert_ambiguous_orders(&ambiguous, &inputs, context);
    assert_scopes_dropped_and_seven(&select_column(grouped, s1_id, "id"), &inputs);
}

fn numeric_amounts(amounts: &[Option<&str>]) -> SymTable {
    let row = |(idx, &amount)| sym_row(true, vec![int_val(Some(idx % 2)), numeric_val(amount)]);
    let rows = (0_i64..).zip(amounts).map(row).collect();
    sym_table(columns(Some("t"), &[("k", SqlType::Int), ("amt", SqlType::Numeric)]), rows)
}

#[test]
fn numeric_sum_is_numeric_null_over_empty_input_and_keeps_duplicates() {
    let aggs = [agg(AggFunc::Sum, uref("amt"), "total"), agg(AggFunc::Count, uref("amt"), "n")];
    let empty = encode_aggregate(&numeric_amounts(&[]), &[], &aggs).expect("empty sum");
    assert_eq!(schema_of(&empty)[0], col_meta(None, "total", SqlType::Numeric));
    assert_eq!(schema_of(&empty)[1], col_meta(None, "n", SqlType::Int));
    assert_numeric_val(&empty.rows[0].vals[0], None);
    assert_int_val(&empty.rows[0].vals[1], Some(0));

    let duplicates = numeric_amounts(&[Some("1.25"), Some("1.25"), None, Some("-0.5")]);
    let total = encode_aggregate(&duplicates, &[], &aggs).expect("sum");
    assert_numeric_val(&total.rows[0].vals[0], Some("2"));
    assert_int_val(&total.rows[0].vals[1], Some(3));

    let grouped = encode_aggregate(&duplicates, &[uref("k")], &aggs).expect("grouped sum");
    assert_eq!(schema_of(&grouped)[1], col_meta(None, "total", SqlType::Numeric));
    assert_numeric_val(&grouped.rows[0].vals[1], Some("1.25"));
    assert_numeric_val(&grouped.rows[1].vals[1], Some("0.75"));
}

#[test]
fn numeric_sum_propagates_nan_and_opposite_infinities() {
    let sum = [agg(AggFunc::Sum, uref("amt"), "total")];
    for (amounts, expected) in [
        (&[Some("Infinity"), Some("1"), None][..], "Infinity"),
        (&[Some("Infinity"), Some("-Infinity")], "NaN"),
        (&[Some("NaN"), Some("-Infinity")], "NaN"),
    ] {
        let out = encode_aggregate(&numeric_amounts(amounts), &[], &sum).expect("sum");
        assert_numeric_val(&out.rows[0].vals[0], Some(expected));
    }
}

#[test]
fn distinct_and_group_by_treat_equal_numerics_and_nans_as_one_key() {
    let values = [Some("1"), Some("1.00"), Some("NaN"), Some("NaN"), None, None, Some("Infinity")];
    let rows = values.iter().map(|&value| sym_row(true, vec![numeric_val(value)])).collect();
    let table = sym_table(vec![col_meta(Some("t"), "v", SqlType::Numeric)], rows);
    let expected = [true, false, true, false, true, false, true];
    let count = count_star("n");
    let grouped = assert_one_row_per_key(&table, qref("t", "v"), count, &expected);
    assert_int_val(&grouped.rows[2].vals[1], Some(2));
}

#[test]
fn projected_numeric_arithmetic_and_left_join_padding_keep_the_numeric_type() {
    let inputs = SymInputs::from([(TableName::public("t"), numeric_amounts(&[Some("2.5")]))]);
    let shifted = binary(BinaryOp::Add, column("k"), column("amt"));
    let projected =
        encode(&project(scan("t"), vec![(shifted, "shifted")]), &inputs).expect("project");
    assert_eq!(schema_of(&projected)[0].ty.sql, SqlType::Numeric);
    assert_numeric_val(&projected.rows[0].vals[0], Some("2.5"));

    let right =
        RelationalExpression::Rename { input: Box::new(scan("t")), alias: RelationName::new("r") };
    let plan = join(JoinKind::Left, scan("t"), right, bool_literal(false));
    let joined = encode(&plan, &inputs).expect("left join");
    let padded = joined.rows.iter().find(|row| eval_z3_bool(&row.present)).expect("padded row");
    assert_numeric_val(&padded.vals[3], None);
}

mod ordered_limit {
    use sqlws_ir::{LimitId, NullPlacement, OrderKey, OrderedLimit, SortDirection};
    use z3::{SatResult, Solver};

    use super::*;
    use crate::relational::limit::encode_limit;

    fn key(name: &str, direction: SortDirection, nulls: NullPlacement) -> OrderKey {
        OrderKey { expr: column(name), direction, nulls }
    }

    fn limit(table: SymTable, keys: Vec<OrderKey>, count: u64) -> SymTable {
        let limit = OrderedLimit { id: LimitId(4), count, keys };
        encode_limit(table, &limit, &TextDomain::from_plans([])).unwrap()
    }

    fn x_table<const N: usize>(ty: SqlType, rows: [(bool, SymVal); N]) -> SymTable {
        let rows = rows.into_iter().map(|(present, val)| sym_row(present, vec![val])).collect();
        sym_table(vec![col_meta(None, "x", ty)], rows)
    }

    #[test]
    fn precisely_the_legal_subsets_of_a_tie_can_cross_the_cutoff() {
        let data = x_table(
            SqlType::Int,
            [Some(2), Some(1), Some(2), None, Some(2), Some(0)].map(|n| (n != Some(0), int_val(n))),
        );
        let keys = vec![key("x", SortDirection::Asc, NullPlacement::Last)];
        let out = limit(data.clone(), keys.clone(), 3);
        let repeated = limit(data, keys, 3);
        for (a, b) in out.rows.iter().zip(&repeated.rows) {
            assert!(eval_z3_bool(&a.present.eq(&b.present)));
        }
        let solver = Solver::new();
        for mask in 0u8..64 {
            solver.push();
            for (slot, row) in out.rows.iter().enumerate() {
                solver.assert(row.present.eq(z3::ast::Bool::from_bool(mask & (1 << slot) != 0)));
            }
            let legal = matches!(mask, 0b00_0111 | 0b01_0011 | 0b01_0110);
            assert_eq!(
                solver.check(),
                if legal { SatResult::Sat } else { SatResult::Unsat },
                "mask {mask:06b}"
            );
            solver.pop(1).unwrap();
        }
    }

    #[test]
    fn secondary_keys_choose_within_equal_nulls_and_keep_bag_multiplicities() {
        let rows = [(None, Some(true)), (None, Some(false)), (None, Some(false)), (Some(7), None)]
            .map(|(x, y)| sym_row(true, vec![int_val(x), bool_val(y)]));
        let data =
            sym_table(columns(None, &[("x", SqlType::Int), ("y", SqlType::Bool)]), rows.into());
        let keys = vec![
            key("x", SortDirection::Desc, NullPlacement::First),
            key("y", SortDirection::Asc, NullPlacement::Last),
        ];
        assert_eq!(visible(&limit(data.clone(), keys.clone(), 2)), [false, true, true, false]);
        assert_eq!(visible(&limit(data.clone(), keys.clone(), 99)), [true; 4]);
        let empty = limit(data, keys.clone(), 0);
        assert!(empty.rows.is_empty());
        assert!(limit(empty, keys, 1).rows.is_empty());
    }

    #[test]
    fn descending_numeric_ranks_nan_above_positive_infinity_then_finite_values() {
        let values = [Some("Infinity"), Some("0.5"), Some("NaN"), None, Some("-Infinity")];
        let data = x_table(SqlType::Numeric, values.map(|n| (true, numeric_val(n))));
        let keys = vec![key("x", SortDirection::Desc, NullPlacement::Last)];
        let top_one = limit(data.clone(), keys.clone(), 1);
        assert_eq!(visible(&top_one), [false, false, true, false, false]);
        assert_eq!(visible(&limit(data, keys, 2)), [true, false, true, false, false]);
    }

    #[test]
    fn distinct_eliminates_duplicates_before_limiting() {
        let data = x_table(SqlType::Int, [1, 1, 2, 3].map(|n| (true, int_val(Some(n)))));
        let keys = vec![key("x", SortDirection::Asc, NullPlacement::Last)];
        let out = limit(encode_distinct(&data).unwrap(), keys, 2);
        assert_eq!(visible(&out), [true, false, true, false]);
    }
}

#[test]
fn count_distinct_values_are_local_to_groups_and_skip_absent_occurrences() {
    let schema = columns(None, &[("k", SqlType::Int), ("v", SqlType::Int)]);
    let rows = [
        (false, None, Some(5)),
        (true, Some(1), Some(5)),
        (true, None, Some(5)),
        (true, Some(1), Some(5)),
        (true, None, Some(7)),
        (true, Some(2), None),
        (true, None, None),
    ]
    .map(|(present, k, v)| sym_row(present, vec![int_val(k), int_val(v)]));
    let operations = [
        agg_distinct(AggFunc::Count, uref("v"), "n"),
        agg_distinct(AggFunc::Count, uref("k"), "keys"),
        agg(AggFunc::Count, uref("v"), "all_n"),
        agg(AggFunc::Sum, uref("v"), "s"),
    ];
    let out = encode_aggregate(&sym_table(schema, rows.into()), &[uref("k")], &operations).unwrap();
    let present: Vec<_> = out.rows.iter().filter(|r| eval_z3_bool(&r.present)).collect();
    assert_eq!(present.len(), 3);
    let expected = [
        [Some(1), Some(1), Some(1), Some(2), Some(10)],
        [None, Some(2), Some(0), Some(2), Some(12)],
        [Some(2), Some(0), Some(1), Some(0), None],
    ];
    for (row, values) in present.iter().zip(expected) {
        assert_ints(&row.vals, &values);
    }
}

#[test]
fn count_distinct_handles_empty_input_numeric_special_values_and_text_keys() {
    let schema = columns(None, &[("a", SqlType::Numeric), ("b", SqlType::Text)]);
    let ops = [
        agg_distinct(AggFunc::Count, uref("a"), "na"),
        agg_distinct(AggFunc::Count, uref("b"), "nb"),
    ];
    let empty = sym_table(schema.clone(), vec![]);
    let out = encode_aggregate(&empty, &[], &ops).unwrap();
    assert_eq!(out.rows.len(), 1);
    assert_int_val(&out.rows[0].vals[0], Some(0));
    assert!(encode_aggregate(&empty, &[uref("a")], &ops).unwrap().rows.is_empty());
    let rows = [
        (Some("NaN"), Some(1)),
        (Some("NaN"), Some(2)),
        (None, None),
        (Some("1.0"), None),
        (Some("1.00"), Some(1)),
        (Some("-Infinity"), Some(2)),
        (Some("Infinity"), None),
    ]
    .map(|(a, b)| sym_row(true, vec![numeric_val(a), text_val(b)]));
    let out = encode_aggregate(&sym_table(schema, rows.into()), &[], &ops).unwrap();
    assert_ints(&out.rows[0].vals, &[Some(4), Some(2)]);
}
