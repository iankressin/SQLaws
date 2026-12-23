use crate::scalar::ScalarCx;
use crate::test_support::*;

use super::aggregate::{GroupView, encode_aggregate};
use super::limit::encode_limit;
use super::{encode_distinct, encode_rel};

fn assert_sum_rejected(table: &SymTable, columns: &[&str]) {
    for column in columns {
        let error = encode_aggregate(table, &[], &[agg_sum(uref(column), "s")]).err();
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

fn assert_ints(vals: &[SymVal], expected: &[Option<i64>]) {
    assert_vals(vals, &expected.iter().copied().map(int_val).collect::<Vec<_>>());
}

fn star_count_and_sum(column: ColumnRef) -> [AggregateExpression; 3] {
    let count = agg_count(column.clone(), "cnt");
    [agg_count_star("cnt_all"), count, agg_sum(column, "sum")]
}

fn count_distinct(column: ColumnRef, alias: &str) -> AggregateExpression {
    agg_item(AggOp::distinct(AggFunc::Count, column), alias)
}

const TEMPORAL: [(&str, SqlType); 3] =
    [("d", SqlType::Date), ("ts", SqlType::Timestamp), ("tz", SqlType::TimestampTz)];

fn output_columns(qualifier: Option<&str>, columns: &[(&str, SqlType)]) -> Vec<OutputColumn> {
    columns.iter().map(|&(name, ty)| col_meta(qualifier, name, ty)).collect()
}

fn encode(plan: &RelationalExpression, inputs: &SymInputs) -> Result<SymTable, SolverError> {
    encode_rel(plan, inputs, &ScalarCx::new(&TextDomain::from_plans([plan])))
}

fn assert_same_visible_rows(actual: &SymTable, ordinary: &SymTable) {
    assert_eq!(actual.schema, ordinary.schema);
    let present = |row: &&SymRow| eval_z3_bool(&row.present);
    let actual: Vec<_> = actual.rows.iter().filter(present).collect();
    let ordinary: Vec<_> = ordinary.rows.iter().filter(present).collect();
    assert_eq!(actual.len(), ordinary.len());
    for (row, expected) in actual.into_iter().zip(ordinary) {
        assert_vals(&row.vals, &expected.vals);
    }
}

#[test]
fn grouped_left_joins_match_ordinary_joins_only_compacting_complete_keys() {
    let keys = [("a", SqlType::Int), ("b", SqlType::Int)];
    let left = [(Some(1), 2), (Some(1), 2), (Some(2), 3), (None, 2), (Some(4), 2), (Some(5), 2)]
        .map(|(a, b)| sym_row(true, vec![int_val(a), int_val(Some(b))]));
    let left = sym_table(output_columns(None, &keys), left.into());
    let mut columns = output_columns(None, &keys);
    columns.push(col_meta(None, "amount", SqlType::Numeric));
    let rows = [
        (Some(1), 2, Some("1.25")),
        (Some(1), 2, Some("1.25")),
        (Some(1), 3, Some("7")),
        (Some(2), 3, None),
        (None, 2, Some("Infinity")),
        (Some(4), 2, Some("NaN")),
    ]
    .map(|(a, b, value)| sym_row(true, vec![int_val(a), int_val(Some(b)), numeric_val(value)]));
    let right = sym_table(columns, rows.into());
    let inputs = SymInputs::from([(TableName::public("l"), left), (TableName::public("r"), right)]);
    let grouped =
        aggregate(scan("r"), vec![uref("a"), uref("b")], vec![agg_sum(uref("amount"), "s")]);
    let projected = |y| {
        let items = vec![(ucol("s"), "total"), (y, "y"), (ucol("a"), "x")];
        rename(project(grouped.clone(), items), "totals")
    };
    let right = projected(ucol("b"));
    let x = eq(ucol("x"), ucol("a"));
    let y = eq(ucol("b"), ucol("y"));
    let both = and(x.clone(), y.clone());
    let residual = gt(ucol("total"), int_lit(3));
    let cases = [
        (right.clone(), both.clone(), true),
        (right.clone(), and(both.clone(), residual), true),
        (right.clone(), and(x.clone(), eq(ucol("y"), add(ucol("b"), int_lit(0)))), true),
        (right.clone(), and(x.clone(), eq(int_lit(2), ucol("y"))), true),
        (right.clone(), x.clone(), false),
        (right.clone(), and(x.clone(), eq(ucol("y"), ucol("y"))), false),
        (right.clone(), or(x.clone(), y), false),
        (right.clone(), and(x, eq(add(ucol("y"), int_lit(0)), ucol("b"))), false),
        (projected(add(ucol("b"), int_lit(0))), both.clone(), false),
        (projected(ucol("a")), both, false),
    ];
    for (right, on, compact) in cases {
        let run = |predicate| {
            let plan = join(JoinKind::Left, scan("l"), right.clone(), predicate);
            encode(&plan, &inputs).unwrap()
        };
        let ordinary = run(or(on.clone(), bool_lit(false)));
        let actual = run(on.clone());
        let slots = if compact { 6 } else { 6 * 7 };
        assert_eq!(ordinary.rows.len(), 6 * 7);
        assert_eq!(actual.rows.len(), slots, "{on}");
        assert_same_visible_rows(&actual, &ordinary);
    }
}

#[test]
fn grouped_left_joins_select_typed_values_and_pad_empty_groups() {
    let instant = civil_timestamp(2026, 1, 1, 12);
    for value in [
        int_val(Some(7)),
        bool_val(Some(true)),
        text_val(Some(2)),
        date_val(Some(Date::INFINITY)),
        timestamp_val(Some(instant)),
        timestamptz_val(Some(instant)),
        numeric_val(Some("-Infinity")),
        opaque_val(Some(1)),
    ] {
        let ty = value.sql_type();
        let null = SymVal::null_of_type(ty);
        let left = x_table(ty, [(true, value.clone()), (false, value.clone())]);
        let right = x_table(ty, [(true, value.clone()), (true, value.clone())]);
        for (table, expected) in [(x_table(ty, []), &null), (right, &value)] {
            let inputs = SymInputs::from([
                (TableName::public("l"), left.clone()),
                (TableName::public("r"), table),
            ]);
            let grouped = aggregate(scan("r"), vec![uref("x")], vec![]);
            let on = eq(public_qcol("l", "x"), public_qcol("r", "x"));
            let plan = join(JoinKind::Left, scan("l"), grouped, on);
            let result = encode(&plan, &inputs).unwrap();
            assert_eq!(visible(&result), [true, false]);
            assert_same_val(&result.rows[0].vals[1], expected);
        }
    }
}

#[test]
fn compact_left_join_preserves_multiplicity_and_values_for_each_symbolic_left_row() {
    let catalog = tables(&[("l", "id int, keep bool"), ("r", "k numeric, v int")]);
    let (inputs, constraints) =
        crate::encode::alloc_input_tables(&catalog, 2, InputDomain::POSTGRES);
    let grouped = aggregate(scan("r"), vec![uref("k")], vec![agg_sum(uref("v"), "s")]);
    let right =
        project(grouped, vec![(ucol("k"), "k"), (ucol("s"), "s"), (is_null(ucol("s")), "empty")]);
    let run = |on| encode(&join(JoinKind::Left, scan("l"), right.clone(), on), &inputs).unwrap();
    let on = and(eq(ucol("id"), ucol("k")), ucol("keep"));
    let ordinary = run(or(on.clone(), bool_lit(false)));
    let compact = run(on);
    assert_eq!(ordinary.rows.len(), 6);
    assert_eq!(compact.rows.len(), 2);
    let mut differences = Vec::new();
    for (row, candidates) in compact.rows.iter().zip(ordinary.rows.chunks_exact(3)) {
        let count = super::count_true(candidates.iter().map(|r| Ok(r.present.clone()))).unwrap();
        let copies = row.present.ite(&Int::from_i64(1), &Int::from_i64(0));
        differences.push(count.val.eq(&copies).not());
        for candidate in candidates {
            let same = super::same_tuple(row, candidate).unwrap();
            differences.push(Bool::and(&[&candidate.present, &same.not()]));
        }
    }
    assert_eq!(check(&constraints, [Bool::or(&differences)]), SatResult::Unsat);
}

#[test]
fn two_grouped_left_joins_keep_one_slot_per_customer_at_bound_three() {
    let catalog = tables(&[
        ("customers", "customer_id int"),
        ("orders", "customer_id int, order_id int"),
        ("items", "order_id int, quantity int"),
        ("payments", "order_id int, amount numeric"),
    ]);
    let (inputs, _) = crate::encode::alloc_input_tables(&catalog, 3, InputDomain::POSTGRES);
    let report = |ordinary| {
        let mut plan = scan("customers");
        for (table, value, alias) in
            [("items", "quantity", "units"), ("payments", "amount", "paid")]
        {
            let on = eq(public_qcol(table, "order_id"), public_qcol("orders", "order_id"));
            let joined = join(JoinKind::Inner, scan(table), scan("orders"), on);
            let totals =
                aggregate(joined, vec![uref("customer_id")], vec![agg_sum(uref(value), "s")]);
            let right = rename(
                project(totals, vec![(ucol("customer_id"), "id"), (ucol("s"), "total")]),
                alias,
            );
            let id = column(qref_in(RelationName::new(alias), "id"));
            let on = eq(id, public_qcol("customers", "customer_id"));
            let on = if ordinary { or(on, bool_lit(false)) } else { on };
            plan = join(JoinKind::Left, plan, right, on);
        }
        encode(&plan, &inputs).unwrap()
    };
    let ordinary = report(true);
    let compact = report(false);
    assert_eq!(ordinary.rows.len(), 300);
    assert_eq!(compact.rows.len(), 3);
    assert_eq!(compact.schema, ordinary.schema);
    for (output, input) in compact.rows.iter().zip(&inputs[&TableName::public("customers")].rows) {
        assert_eq!(output.present, input.present);
    }
}

#[test]
fn left_joins_null_pad_right_columns_with_their_own_types_and_projections_keep_numeric() {
    let rows =
        vec![sym_row(true, vec![int_val(Some(10))]), sym_row(false, vec![int_val(Some(20))])];
    let orders = sym_table(output_columns(Some("orders"), &[("id", SqlType::Int)]), rows);
    let key_match = eq(public_qcol("orders", "id"), public_qcol("payments", "order_id"));
    for (right, on) in [
        ([("order_id", SqlType::Int), ("paid", SqlType::Bool), ("note", SqlType::Text)], key_match),
        (TEMPORAL, bool_lit(true)),
    ] {
        let payments = sym_table(output_columns(Some("payments"), &right), Vec::new());
        let inputs = SymInputs::from([
            (TableName::public("orders"), orders.clone()),
            (TableName::public("payments"), payments),
        ]);
        let plan = join(JoinKind::Left, scan("orders"), scan("payments"), on);
        let out = encode(&plan, &inputs).expect("left join must encode");
        assert_eq!(visible(&out), [true, false]);
        assert_ints(&out.rows[0].vals[..1], &[Some(10)]);
        assert_vals(&out.rows[0].vals[1..], &right.map(|(_, ty)| SymVal::null_of_type(ty)));
    }
    let inputs = SymInputs::from([(TableName::public("t"), numeric_amounts(&[Some("2.5")]))]);
    let shifted = project(scan("t"), vec![(add(ucol("k"), ucol("amt")), "shifted")]);
    let projected = encode(&shifted, &inputs).expect("project");
    assert_vals(&projected.rows[0].vals, &[numeric_val(Some("2.5"))]);
    let plan = join(JoinKind::Left, scan("t"), rename(scan("t"), "r"), bool_lit(false));
    let joined = encode(&plan, &inputs).expect("left join");
    let padded = joined.rows.iter().find(|row| eval_z3_bool(&row.present)).expect("padded row");
    assert_same_val(&padded.vals[3], &numeric_val(None));
}

#[test]
fn full_joins_emit_matches_then_each_unmatched_row_padded_with_typed_nulls() {
    let left = |rows: &[(bool, Option<i64>, i64)]| {
        let row = |&(present, k, x): &_| sym_row(present, vec![int_val(k), int_val(Some(x))]);
        let columns = output_columns(None, &[("k", SqlType::Int), ("x", SqlType::Int)]);
        sym_table(columns, rows.iter().map(row).collect())
    };
    let right = |rows: &[(bool, Option<i64>, &str)]| {
        let row = |&(present, k, y): &_| sym_row(present, vec![int_val(k), numeric_val(Some(y))]);
        let columns = output_columns(None, &[("k", SqlType::Int), ("y", SqlType::Numeric)]);
        sym_table(columns, rows.iter().map(row).collect())
    };
    let pair =
        |k, x, y| vec![int_val(Some(k)), int_val(Some(x)), int_val(Some(k)), numeric_val(Some(y))];
    let left_only = |k, x| vec![int_val(k), int_val(Some(x)), int_val(None), numeric_val(None)];
    let right_only = |k, y| vec![int_val(None), int_val(None), int_val(k), numeric_val(Some(y))];
    let on = eq(public_qcol("l", "k"), public_qcol("r", "k"));
    let one = [(true, Some(1), 10)];
    let absent = [(false, Some(1), 10)];
    let many = [(true, Some(1), 10), (true, Some(1), 10), (true, None, 11), (true, Some(2), 12)];
    let unmatched = [left_only(None, 11), left_only(Some(2), 12), right_only(None, "2")];
    let cases = [
        (left(&[]), right(&[]), on.clone(), vec![]),
        (left(&one), right(&[]), on.clone(), vec![left_only(Some(1), 10)]),
        (left(&[]), right(&[(true, None, "0.5")]), on.clone(), vec![right_only(None, "0.5")]),
        (left(&absent), right(&[(true, Some(1), "2")]), on.clone(), vec![right_only(Some(1), "2")]),
        (left(&one), right(&[(false, Some(1), "2")]), on.clone(), vec![left_only(Some(1), 10)]),
        (
            left(&many),
            right(&[(true, Some(1), "1"), (true, Some(1), "1"), (true, None, "2")]),
            on,
            vec![pair(1, 10, "1"); 4].into_iter().chain(unmatched).collect(),
        ),
        (
            left(&one),
            right(&[(true, Some(1), "1")]),
            null_lit(),
            vec![left_only(Some(1), 10), right_only(Some(1), "1")],
        ),
        (left(&one), right(&[(true, Some(1), "1")]), bool_lit(true), vec![pair(1, 10, "1")]),
    ];
    for (left, right, on, expected) in cases {
        let slots = left.rows.len() * right.rows.len() + left.rows.len() + right.rows.len();
        let inputs =
            SymInputs::from([(TableName::public("l"), left), (TableName::public("r"), right)]);
        let out = encode(&join(JoinKind::Full, scan("l"), scan("r"), on), &inputs).unwrap();
        assert!(out.schema.columns.iter().all(|column| column.nullable));
        assert_eq!(out.rows.len(), slots);
        let rows: Vec<_> = out.rows.iter().filter(|row| eval_z3_bool(&row.present)).collect();
        assert_eq!(rows.len(), expected.len());
        for (row, vals) in rows.into_iter().zip(&expected) {
            assert_vals(&row.vals, vals);
        }
    }
}

#[test]
fn null_projections_preserve_column_and_value_types_even_with_no_rows() {
    let typed = [[("i", SqlType::Int), ("b", SqlType::Bool), ("s", SqlType::Text)], TEMPORAL];
    let mut columns: Vec<_> = typed.into_iter().flatten().collect();
    let mut items: Vec<_> = columns.iter().map(|&(name, ty)| (typed_null_lit(ty), name)).collect();
    items.push((null_lit(), "untyped"));
    columns.push(("untyped", SqlType::Text));
    let plan = project(scan("t"), items);
    let nulls: Vec<_> = columns.iter().map(|&(_, ty)| SymVal::null_of_type(ty)).collect();
    for presences in [&[][..], &[true, true, false][..]] {
        let out = encode(&plan, &single_column_inputs(presences)).expect("project");
        assert_eq!(schema_of(&out), output_columns(None, &columns));
        assert_eq!(out.rows.len(), presences.len());
        for row in &out.rows {
            assert_vals(&row.vals, &nulls);
        }
    }
}

#[test]
fn int_and_numeric_aggregates_handle_empty_inputs_null_keys_and_duplicates_and_reject_bool_sums() {
    let aggs = star_count_and_sum(uref("v"));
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
    let schema = output_columns(Some("orders"), &[("k", SqlType::Int), ("amt", SqlType::Int)]);
    let group_by = [qref("orders", "k")];
    let aggs = star_count_and_sum(qref("orders", "amt"));
    let empty = sym_table(schema.clone(), Vec::new());
    let empty_out = encode_aggregate(&empty, &group_by, &aggs).expect("empty grouped agg");
    assert!(empty_out.rows.is_empty());
    let rows = [(Some(10), Some(5)), (Some(10), Some(5)), (None, None), (None, Some(7))]
        .map(|(k, amt)| sym_row(true, vec![int_val(k), int_val(amt)]));
    let table = sym_table(schema, rows.into());
    let out = encode_aggregate(&table, &group_by, &aggs).expect("grouped");
    assert_eq!(visible(&out), [true, false, true, false]);
    assert_ints(&out.rows[0].vals, &[Some(10), Some(2), Some(2), Some(10)]);
    assert_ints(&out.rows[2].vals, &[None, Some(2), Some(1), Some(7)]);
    let group_only = encode_aggregate(&table, &group_by, &[]).expect("group-only aggregate");
    assert_eq!(visible(&group_only), [true, false, true, false]);
    assert_eq!(schema_of(&group_only), vec![col_meta(Some("orders"), "k", SqlType::Int)]);
    let flags = sym_table(vec![col_meta(None, "flag", SqlType::Bool)], Vec::new());
    assert_sum_rejected(&flags, &["flag"]);
    let aggs = [agg_sum(uref("amt"), "total"), agg_count(uref("amt"), "n")];
    let empty = encode_aggregate(&numeric_amounts(&[]), &[], &aggs).expect("empty sum");
    assert_vals(&empty.rows[0].vals, &[numeric_val(None), int_val(Some(0))]);
    let duplicates = numeric_amounts(&[Some("1.25"), Some("1.25"), None, Some("-0.5")]);
    let total = encode_aggregate(&duplicates, &[], &aggs).expect("sum");
    assert_vals(&total.rows[0].vals, &[numeric_val(Some("2")), int_val(Some(3))]);
    let grouped = encode_aggregate(&duplicates, &[uref("k")], &aggs).expect("grouped sum");
    assert_same_val(&grouped.rows[0].vals[1], &numeric_val(Some("1.25")));
    assert_same_val(&grouped.rows[1].vals[1], &numeric_val(Some("0.75")));
}

fn assert_one_row_per_key(
    table: &SymTable,
    key: ColumnRef,
    aggregate: AggregateExpression,
    expected: &[bool],
) -> SymTable {
    assert_eq!(visible(&encode_distinct(table).expect("distinct must encode")), expected);
    let grouped = encode_aggregate(table, &[key], &[aggregate]).expect("group by must encode");
    assert_eq!(visible(&grouped), expected);
    grouped
}

#[test]
fn distinct_and_group_by_keep_one_row_per_key_including_projected_typed_nulls_and_empty_inputs() {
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
    let table = sym_table(output_columns(Some("t"), &TEMPORAL), rows.into());
    let count_ts = agg_count(qref("t", "ts"), "n");
    let grouped =
        assert_one_row_per_key(&table, qref("t", "d"), count_ts, &[true, false, true, false, true]);
    assert_ints(&grouped.rows[0].vals[1..], &[Some(2)]);
    assert_ints(&grouped.rows[2].vals[1..], &[Some(0)]);
    assert_sum_rejected(&table, &["ts", "tz"]);
    let values = [Some("1"), Some("1.00"), Some("NaN"), Some("NaN"), None, None, Some("Infinity")];
    let rows = values.iter().map(|&value| sym_row(true, vec![numeric_val(value)])).collect();
    let table = sym_table(vec![col_meta(Some("t"), "v", SqlType::Numeric)], rows);
    let expected = [true, false, true, false, true, false, true];
    let grouped = assert_one_row_per_key(&table, qref("t", "v"), agg_count_star("n"), &expected);
    assert_ints(&grouped.rows[2].vals[1..], &[Some(2)]);
    let schema = vec![col_meta(Some("t"), "k", SqlType::Int)];
    let empty = encode_distinct(&sym_table(schema.clone(), Vec::new())).expect("empty");
    assert!(empty.rows.is_empty());
    assert_eq!(schema_of(&empty), schema);
    let rows = [(false, Some(1)), (true, Some(1)), (true, Some(1)), (true, None), (true, None)]
        .map(|(present, k)| sym_row(present, vec![int_val(k)]));
    let out = encode_distinct(&sym_table(schema, rows.into())).expect("distinct must encode");
    assert_eq!(visible(&out), [false, true, false, true, false]);
    assert_eq!(schema_of(&out)[0].qualifier, Some(TableName::public("t").qualifier()));
    let projected = project(scan("t"), vec![(typed_null_lit(SqlType::Date), "d")]);
    let deduplicated = distinct(projected.clone());
    let counts = vec![agg_count_star("n"), agg_count(uref("d"), "c")];
    let grouped = aggregate(projected, vec![uref("d")], counts);
    let duplicates = single_column_inputs(&[true, true, false, true]);
    let out = encode(&deduplicated, &duplicates).expect("distinct");
    assert_eq!(visible(&out), [true, false, false, false]);
    assert_eq!(schema_of(&out), vec![col_meta(None, "d", SqlType::Date)]);
    let out = encode(&grouped, &duplicates).expect("group by");
    assert_eq!(visible(&out), [true, false, false, false]);
    assert_eq!(schema_of(&out)[0], col_meta(None, "d", SqlType::Date));
    let date_null = SymVal::null_of_type(SqlType::Date);
    assert_vals(&out.rows[0].vals, &[date_null, int_val(Some(3)), int_val(Some(0))]);
    let empty = single_column_inputs(&[]);
    assert!(encode(&deduplicated, &empty).expect("empty distinct").rows.is_empty());
    assert!(encode(&grouped, &empty).expect("empty group by").rows.is_empty());
}

#[test]
fn union_all_keeps_each_slot_of_both_inputs_and_distinct_folds_nulls_across_them() {
    let ints = |rows: &[(bool, Option<i64>)]| {
        let rows = rows.iter().map(|&(present, n)| sym_row(present, vec![int_val(n)])).collect();
        sym_table(vec![col_meta(None, "x", SqlType::Int)], rows)
    };
    let left: &[_] = &[(true, Some(1)), (true, Some(1)), (false, Some(2)), (true, None)];
    let right: &[_] = &[(true, Some(1)), (false, None), (true, None), (true, Some(2))];
    let absent: &[_] = &[(false, Some(1)), (false, None)];
    for (left, right, deduplicated) in [
        (left, right, vec![true, false, false, true, false, false, false, true]),
        (left, &[], vec![true, false, false, true]),
        (&[], right, vec![true, false, true, true]),
        (absent, right, vec![false, false, true, false, true, true]),
        (absent, absent, vec![false; 4]),
        (&[], &[], vec![]),
    ] {
        let inputs = SymInputs::from([
            (TableName::public("l"), ints(left)),
            (TableName::public("r"), ints(right)),
        ]);
        let plan = union_all(scan("l"), scan("r"));
        let out = encode(&plan, &inputs).unwrap();
        let slots = [left, right].concat();
        let present: Vec<_> = slots.iter().map(|&(present, _)| present).collect();
        assert_eq!(visible(&out), present);
        for (row, (_, value)) in out.rows.iter().zip(slots) {
            assert_ints(&row.vals, &[value]);
        }
        assert_eq!(schema_of(&out), [col_meta(None, "x", SqlType::Int)]);
        assert_eq!(visible(&encode(&distinct(plan), &inputs).unwrap()), deduplicated);
    }
}

#[test]
fn union_all_rejects_inputs_with_different_columns() {
    let inputs = SymInputs::from([
        (TableName::public("l"), x_table(SqlType::Int, [(true, int_val(Some(1)))])),
        (TableName::public("r"), x_table(SqlType::Text, [(true, text_val(Some(1)))])),
    ]);
    let narrow = || scan("l");
    let wide = project(scan("l"), vec![(ucol("x"), "x"), (ucol("x"), "y")]);
    let width = IrError::UnionWidthMismatch { left: 1, right: 2 };
    let types = IrError::TypeMismatch {
        expected: SqlType::Int,
        actual: SqlType::Text,
        context: TypeContext::UnionColumn,
    };
    for (right, error) in [(wide, width), (scan("r"), types)] {
        let result = encode(&union_all(narrow(), right), &inputs).map(|_| ());
        assert_eq!(result, Err(SolverError::Ir(error)));
    }
}

fn single_column_inputs(presences: &[bool]) -> SymInputs {
    let rows = presences.iter().map(|&present| sym_row(present, vec![int_val(Some(7))])).collect();
    let table = sym_table(vec![col_meta(Some("t"), "id", SqlType::Int)], rows);
    SymInputs::from([(TableName::public("t"), table)])
}

fn orders_in(schema: &str) -> TableName {
    TableName::qualified(schema, "orders")
}

fn one_row_orders(schema: &str, column: Option<&str>) -> SymTable {
    let qualifier = orders_in(schema).qualifier();
    let scoped = |name| scoped_col(qualifier.clone(), name, SqlType::Int);
    let columns: Vec<OutputColumn> = column.map(scoped).into_iter().collect();
    let vals = columns.iter().map(|_| int_val(Some(7))).collect();
    let schema = OutputSchema::with_scopes(columns, BTreeSet::from([qualifier]));
    SymTable { schema, rows: vec![sym_row(true, vals)] }
}

fn two_schema_orders_inputs(left_col: &str, right_col: Option<&str>) -> SymInputs {
    SymInputs::from([
        (orders_in("s1"), one_row_orders("s1", Some(left_col))),
        (orders_in("s2"), one_row_orders("s2", right_col)),
    ])
}

fn join_both_orders(on: ScalarExpression) -> RelationalExpression {
    join(JoinKind::Inner, scan_table(&orders_in("s1")), scan_table(&orders_in("s2")), on)
}

fn assert_projection_reads_seven(input: Plan, col_ref: ColumnRef, inputs: &SymInputs) {
    let out = encode(&project(input, vec![(column(col_ref), "v")]), inputs).expect("3-part ok");
    assert_ints(&out.rows[0].vals, &[Some(7)]);
}

#[test]
fn bare_orders_stay_ambiguous_in_join_on_and_exact_refs_read_through_joins_and_aggregates() {
    let inputs = two_schema_orders_inputs("only_s1", None);
    let bare_only_s1 = qref_in(RelationName::new("orders"), "only_s1");
    let ambiguous_on = join_both_orders(eq(column(bare_only_s1), int_lit(7)));
    let ambiguous = SolverError::Ir(IrError::AmbiguousTable(RelationName::new("orders")));
    assert_eq!(encode(&ambiguous_on, &inputs).map(|_| ()), Err(ambiguous));
    let exact = qref_in(orders_in("s1"), "only_s1");
    assert_projection_reads_seven(join_both_orders(bool_lit(true)), exact, &inputs);
    let inputs = two_schema_orders_inputs("id", Some("id"));
    let (s1_id, s2_id) = (qref_in(orders_in("s1"), "id"), qref_in(orders_in("s2"), "id"));
    let joined = join_both_orders(eq(column(s1_id.clone()), column(s2_id)));
    let grouped = aggregate(joined, vec![s1_id.clone()], vec![agg_count_star("cnt")]);
    assert_projection_reads_seven(grouped, s1_id, &inputs);
}

fn numeric_amounts(amounts: &[Option<&str>]) -> SymTable {
    let row = |(idx, &amount)| sym_row(true, vec![int_val(Some(idx % 2)), numeric_val(amount)]);
    let rows = (0_i64..).zip(amounts).map(row).collect();
    sym_table(output_columns(Some("t"), &[("k", SqlType::Int), ("amt", SqlType::Numeric)]), rows)
}

fn key(name: &str, direction: SortDirection, nulls: NullPlacement) -> OrderKey {
    OrderKey { expr: ucol(name), direction, nulls }
}

fn limit(table: SymTable, keys: Vec<OrderKey>, count: u64) -> SymTable {
    limit_per(table, &[], keys, count)
}

fn limit_per(table: SymTable, partition: &[&str], keys: Vec<OrderKey>, count: u64) -> SymTable {
    let partition = partition.iter().map(|name| ucol(name)).collect();
    let limit = OrderedLimit { id: LimitId(4), partition, count, keys };
    encode_limit(table, &limit, &ScalarCx::new(&TextDomain::from_plans([]))).unwrap()
}

fn x_table<const N: usize>(ty: SqlType, rows: [(bool, SymVal); N]) -> SymTable {
    let rows = rows.into_iter().map(|(present, val)| sym_row(present, vec![val])).collect();
    sym_table(vec![col_meta(None, "x", ty)], rows)
}

#[test]
fn ordered_limits_cross_ties_legally_keep_bag_multiplicities_and_rank_nan_first_after_distinct() {
    let values = [Some(2), Some(1), Some(2), None, Some(2), Some(0)];
    let data = x_table(SqlType::Int, values.map(|n| (n != Some(0), int_val(n))));
    let keys = vec![key("x", SortDirection::Asc, NullPlacement::Last)];
    let out = limit(data.clone(), keys.clone(), 3);
    let repeated = limit(data, keys, 3);
    for (first, second) in out.rows.iter().zip(&repeated.rows) {
        assert_unsat([first.present.eq(&second.present).not()]);
    }
    for mask in 0u8..64 {
        let pins = out
            .rows
            .iter()
            .enumerate()
            .map(|(slot, row)| row.present.eq(Bool::from_bool(mask & (1 << slot) != 0)));
        let legal = matches!(mask, 0b00_0111 | 0b01_0011 | 0b01_0110);
        let expected = if legal { SatResult::Sat } else { SatResult::Unsat };
        assert_eq!(check(&[], pins), expected, "mask {mask:06b}");
    }
    let rows = [(None, Some(true)), (None, Some(false)), (None, Some(false)), (Some(7), None)]
        .map(|(x, y)| sym_row(true, vec![int_val(x), bool_val(y)]));
    let data =
        sym_table(output_columns(None, &[("x", SqlType::Int), ("y", SqlType::Bool)]), rows.into());
    let keys = vec![
        key("x", SortDirection::Desc, NullPlacement::First),
        key("y", SortDirection::Asc, NullPlacement::Last),
    ];
    assert_eq!(visible(&limit(data.clone(), keys.clone(), 2)), [false, true, true, false]);
    assert_eq!(visible(&limit(data.clone(), keys.clone(), 99)), [true; 4]);
    let empty = limit(data, keys.clone(), 0);
    assert!(empty.rows.is_empty());
    assert!(limit(empty, keys, 1).rows.is_empty());
    let values = [Some("Infinity"), Some("0.5"), Some("NaN"), None, Some("-Infinity")];
    let data = x_table(SqlType::Numeric, values.map(|n| (true, numeric_val(n))));
    let keys = vec![key("x", SortDirection::Desc, NullPlacement::Last)];
    assert_eq!(visible(&limit(data.clone(), keys.clone(), 1)), [false, false, true, false, false]);
    assert_eq!(visible(&limit(data, keys, 2)), [true, false, true, false, false]);
    let data = x_table(SqlType::Int, [1, 1, 2, 3].map(|n| (true, int_val(Some(n)))));
    let keys = vec![key("x", SortDirection::Asc, NullPlacement::Last)];
    let out = limit(encode_distinct(&data).unwrap(), keys, 2);
    assert_eq!(visible(&out), [true, false, true, false]);
}

#[test]
fn a_cutoff_per_group_reaches_every_tied_subset_of_all_groups_at_once() {
    let rows = [(Some(1), 5), (None, 7), (Some(1), 5), (None, 7), (Some(1), 5), (Some(2), 3)]
        .map(|(g, x)| sym_row(true, vec![int_val(g), int_val(Some(x))]));
    let absent = sym_row(false, vec![int_val(Some(1)), int_val(Some(0))]);
    let data = sym_table(
        output_columns(None, &[("g", SqlType::Int), ("x", SqlType::Int)]),
        rows.into_iter().chain([absent]).collect(),
    );
    let groups = [0b001_0101_u8, 0b000_1010, 0b010_0000];
    let by_x = || vec![key("x", SortDirection::Asc, NullPlacement::Last)];
    for (keys, count) in [(by_x(), 1), (by_x(), 2), (vec![], 1), (vec![], 2)] {
        let out = limit_per(data.clone(), &["g"], keys, count);
        for mask in 0u8..128 {
            let pins = out
                .rows
                .iter()
                .enumerate()
                .map(|(slot, row)| row.present.eq(Bool::from_bool(mask & (1 << slot) != 0)));
            let kept = |group: u8| u64::from((mask & group).count_ones());
            let full = |group: u8| count.min(u64::from(group.count_ones()));
            let legal =
                mask & 0b100_0000 == 0 && groups.iter().all(|group| kept(*group) == full(*group));
            let expected = if legal { SatResult::Sat } else { SatResult::Unsat };
            assert_eq!(check(&[], pins), expected, "{count} per group, mask {mask:07b}");
        }
    }
    assert!(limit_per(data, &["g"], by_x(), 0).rows.is_empty());
}

#[test]
fn cutoffs_per_group_compare_whole_partition_tuples_by_value() {
    let rows = [
        (Some("1.0"), Some(true), 4),
        (Some("1.00"), Some(true), 3),
        (Some("1"), None, 2),
        (Some("NaN"), None, 1),
        (Some("NaN"), None, 0),
        (None, None, 6),
        (None, None, 5),
    ]
    .map(|(n, b, x)| sym_row(true, vec![numeric_val(n), bool_val(b), int_val(Some(x))]));
    let columns = [("n", SqlType::Numeric), ("b", SqlType::Bool), ("x", SqlType::Int)];
    let data = sym_table(output_columns(None, &columns), rows.into());
    let keys = || vec![key("x", SortDirection::Asc, NullPlacement::Last)];
    for (partition, expected) in [
        (&["n", "b"][..], [false, true, true, false, true, false, true]),
        (&["n"][..], [false, false, true, false, true, false, true]),
        (&["b"][..], [false, true, false, false, true, false, false]),
    ] {
        let out = limit_per(data.clone(), partition, keys(), 1);
        assert_eq!(visible(&out), expected, "{partition:?}");
    }
    let out = limit_per(data, &["n", "b"], keys(), 2);
    assert_eq!(visible(&out), [true; 7]);
}

#[test]
fn count_distinct_is_local_to_groups_skips_absent_and_null_values_and_compares_by_value() {
    let schema = output_columns(None, &[("k", SqlType::Int), ("v", SqlType::Int)]);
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
        count_distinct(uref("v"), "n"),
        count_distinct(uref("k"), "keys"),
        agg_count(uref("v"), "all_n"),
        agg_sum(uref("v"), "s"),
        count_distinct(uref("v"), "n_again"),
    ];
    let out = encode_aggregate(&sym_table(schema, rows.into()), &[uref("k")], &operations).unwrap();
    let present: Vec<_> = out.rows.iter().filter(|r| eval_z3_bool(&r.present)).collect();
    assert_eq!(present.len(), 3);
    let expected = [
        [Some(1), Some(1), Some(1), Some(2), Some(10), Some(1)],
        [None, Some(2), Some(0), Some(2), Some(12), Some(2)],
        [Some(2), Some(0), Some(1), Some(0), None, Some(0)],
    ];
    for (row, values) in present.iter().zip(expected) {
        assert_ints(&row.vals, &values);
    }
    let schema = output_columns(None, &[("a", SqlType::Numeric), ("b", SqlType::Text)]);
    let ops = ["a", "b"].map(|name| count_distinct(uref(name), &format!("n{name}")));
    let empty = sym_table(schema.clone(), vec![]);
    let out = encode_aggregate(&empty, &[], &ops).unwrap();
    assert_eq!(out.rows.len(), 1);
    assert_ints(&out.rows[0].vals, &[Some(0), Some(0)]);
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

#[test]
fn extrema_skip_nulls_and_nonmembers_and_preserve_special_values() {
    let (neg_infinity, infinity) = (Some(Timestamp::NEG_INFINITY), Some(Timestamp::INFINITY));
    for (lo, hi) in [
        (int_val(Some(-1)), int_val(Some(3))),
        (date_val(Some(Date::NEG_INFINITY)), date_val(Some(Date::INFINITY))),
        (timestamp_val(neg_infinity), timestamp_val(infinity)),
        (timestamptz_val(neg_infinity), timestamptz_val(infinity)),
        (numeric_val(Some("-1.23")), numeric_val(Some("0.1"))),
        (numeric_val(Some("-Infinity")), numeric_val(Some("Infinity"))),
        (numeric_val(Some("Infinity")), numeric_val(Some("NaN"))),
    ] {
        let ty = lo.sql_type();
        let schema = [col_meta(None, "v", ty)];
        let rows = [SymVal::null_of_type(ty), hi.clone(), lo.clone(), lo.clone()]
            .map(|v| sym_row(true, vec![v]));
        let extreme = |direction, members: [bool; 4]| {
            let group = GroupView::new(&schema, &rows, members.map(Bool::from_bool).to_vec());
            group.extreme(0, direction).unwrap()
        };
        for (direction, expected) in [(SortDirection::Asc, &lo), (SortDirection::Desc, &hi)] {
            assert_same_val(&extreme(direction, [true; 4]), expected);
            assert_same_val(&extreme(direction, [true, true, false, false]), &hi);
            assert!(eval_z3_bool(extreme(direction, [true, false, false, false]).is_null()));
            let empty = GroupView::new(&schema, &[], Vec::new()).extreme(0, direction).unwrap();
            assert!(eval_z3_bool(empty.is_null()));
        }
    }
}
