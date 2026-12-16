use std::collections::BTreeSet;

use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, BinaryOp, ColumnName, ColumnRef, Date, IrError, JoinKind,
    Literal, OutputColumn, ProjectionItem, RelationName, RelationalExpression, ScalarExpression,
    SqlType, TableName, Timestamp,
};
use z3::{Config, with_z3_config};

use crate::error::SolverError;
use crate::sym::{SymInputs, SymTable, SymVal};
use crate::test_support::{
    assert_numeric_eq, bool_val, civil_date, civil_timestamp, col_meta, col_meta_qualified,
    date_val, eval_z3_bool, eval_z3_int, int_val, numeric_val, sym_row, sym_table,
    sym_table_with_scopes, text_val, timestamp_val, timestamptz_val,
};
use crate::text_domain::TextDomain;

use super::aggregate::encode_aggregate;

fn assert_rejected_argument(result: &Result<SymTable, SolverError>) {
    let error = result.as_ref().err();
    assert!(matches!(error, Some(SolverError::Ir(IrError::UnsupportedAggregateArgument { .. }))));
}

fn schema_of(table: &SymTable) -> Vec<OutputColumn> {
    let column = |col: &OutputColumn| OutputColumn { nullable: true, ..col.clone() };
    table.schema.columns.iter().map(column).collect()
}
use super::{encode_distinct, encode_rel};

fn assert_int_val(val: &SymVal, expected: Option<i64>) {
    match val {
        SymVal::Int(si) => {
            assert_eq!(eval_z3_bool(&si.is_null), expected.is_none());
            if let Some(v) = expected {
                assert_eq!(eval_z3_int(&si.val), v);
            }
        }
        SymVal::Bool(_)
        | SymVal::Text(_)
        | SymVal::Date(_)
        | SymVal::Timestamp(_)
        | SymVal::TimestampTz(_)
        | SymVal::Numeric(_)
        | SymVal::Opaque(_) => {
            panic!("expected SymVal::Int, got {}", val.sql_type());
        }
    }
}

fn uref(name: &str) -> ColumnRef {
    ColumnRef::unqualified(ColumnName::new(name))
}

fn qref(table: &str, name: &str) -> ColumnRef {
    ColumnRef::qualified(TableName::public(table), ColumnName::new(name))
}

fn agg(op: AggOp, alias: &str) -> AggregateExpression {
    AggregateExpression { op, alias: ColumnName::new(alias) }
}

#[test]
fn left_join_with_empty_right_table_emits_null_padded_right_columns() {
    with_z3_config(&Config::new(), || {
        let left_table = sym_table(
            vec![col_meta(Some("orders"), "id", SqlType::Int)],
            vec![sym_row(true, vec![int_val(Some(10))]), sym_row(false, vec![int_val(Some(20))])],
        );
        let empty_right = sym_table(
            vec![
                col_meta(Some("payments"), "order_id", SqlType::Int),
                col_meta(Some("payments"), "paid", SqlType::Bool),
                col_meta(Some("payments"), "note", SqlType::Text),
            ],
            Vec::new(),
        );
        let inputs = SymInputs::from([
            (TableName::public("orders"), left_table),
            (TableName::public("payments"), empty_right),
        ]);
        let plan = RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(RelationalExpression::Scan {
                table: TableName::public("orders"),
                alias: None,
            }),
            right: Box::new(RelationalExpression::Scan {
                table: TableName::public("payments"),
                alias: None,
            }),
            on: ScalarExpression::Binary {
                op: BinaryOp::Eq,
                left: Box::new(ScalarExpression::Column(qref("orders", "id"))),
                right: Box::new(ScalarExpression::Column(qref("payments", "order_id"))),
            },
        };
        let domain = TextDomain::from_plan(&plan);
        let out = encode_rel(&plan, &inputs, &domain).expect("left join must encode");

        assert_eq!(
            schema_of(&out),
            vec![
                col_meta(Some("orders"), "id", SqlType::Int),
                col_meta(Some("payments"), "order_id", SqlType::Int),
                col_meta(Some("payments"), "paid", SqlType::Bool),
                col_meta(Some("payments"), "note", SqlType::Text),
            ]
        );

        let presences: Vec<bool> = out.rows.iter().map(|r| eval_z3_bool(&r.present)).collect();
        assert_eq!(presences, vec![true, false]);

        let row0 = &out.rows[0];
        assert_int_val(&row0.vals[0], Some(10));
        let right_types: Vec<SqlType> = row0.vals[1..].iter().map(SymVal::sql_type).collect();
        assert_eq!(right_types, vec![SqlType::Int, SqlType::Bool, SqlType::Text]);
        assert!(row0.vals[1..].iter().all(|val| eval_z3_bool(val.is_null())));
    });
}

#[test]
fn distinct_handles_empty_nulls_duplicates_and_absent_rows() {
    with_z3_config(&Config::new(), || {
        let schema = vec![col_meta(Some("t"), "k", SqlType::Int)];
        let empty = encode_distinct(&sym_table(schema.clone(), Vec::new())).expect("empty");
        assert!(empty.rows.is_empty());
        assert_eq!(schema_of(&empty), schema);

        let table = sym_table(
            schema,
            vec![
                sym_row(false, vec![int_val(Some(1))]),
                sym_row(true, vec![int_val(Some(1))]),
                sym_row(true, vec![int_val(Some(1))]),
                sym_row(true, vec![int_val(None)]),
                sym_row(true, vec![int_val(None)]),
            ],
        );
        let out = encode_distinct(&table).expect("distinct must encode");
        assert_eq!(out.rows.len(), 5);
        let presences: Vec<bool> = out.rows.iter().map(|r| eval_z3_bool(&r.present)).collect();
        assert_eq!(presences, vec![false, true, false, true, false]);
        assert_eq!(schema_of(&out)[0].qualifier, Some(TableName::public("t").qualifier()));
    });
}

#[test]
fn ungrouped_aggregate_handles_empty_and_all_null_tables() {
    with_z3_config(&Config::new(), || {
        let schema = vec![col_meta(None, "v", SqlType::Int)];
        let aggs = vec![
            agg(AggOp::count_star(), "cnt_all"),
            agg(AggOp::of(AggFunc::Count, uref("v")), "cnt_v"),
            agg(AggOp::of(AggFunc::Sum, uref("v")), "sum_v"),
        ];
        let empty_out =
            encode_aggregate(&sym_table(schema.clone(), Vec::new()), &[], &aggs).expect("empty");
        assert_eq!(empty_out.rows.len(), 1);
        assert!(eval_z3_bool(&empty_out.rows[0].present));
        assert_int_val(&empty_out.rows[0].vals[0], Some(0));
        assert_int_val(&empty_out.rows[0].vals[1], Some(0));
        assert_int_val(&empty_out.rows[0].vals[2], None);

        let null_table = sym_table(
            schema,
            vec![sym_row(true, vec![int_val(None)]), sym_row(false, vec![int_val(Some(99))])],
        );
        let null_out = encode_aggregate(&null_table, &[], &aggs).expect("all-null agg");
        assert_eq!(null_out.rows.len(), 1);
        assert_int_val(&null_out.rows[0].vals[0], Some(1));
        assert_int_val(&null_out.rows[0].vals[1], Some(0));
        assert_int_val(&null_out.rows[0].vals[2], None);
    });
}

#[test]
fn grouped_aggregate_handles_empty_null_keys_duplicates_and_metadata() {
    with_z3_config(&Config::new(), || {
        let schema = vec![
            col_meta(Some("orders"), "k", SqlType::Int),
            col_meta(Some("orders"), "amt", SqlType::Int),
        ];
        let group_by = vec![qref("orders", "k")];
        let aggs = vec![
            agg(AggOp::count_star(), "cnt_all"),
            agg(AggOp::of(AggFunc::Count, qref("orders", "amt")), "cnt_amt"),
            agg(AggOp::of(AggFunc::Sum, qref("orders", "amt")), "sum_amt"),
        ];

        let empty_out = encode_aggregate(&sym_table(schema.clone(), Vec::new()), &group_by, &aggs)
            .expect("empty grouped agg");
        assert!(empty_out.rows.is_empty());
        assert_eq!(empty_out.schema.columns.len(), 4);

        let table = sym_table(
            schema,
            vec![
                sym_row(true, vec![int_val(Some(10)), int_val(Some(5))]),
                sym_row(true, vec![int_val(Some(10)), int_val(Some(5))]),
                sym_row(true, vec![int_val(None), int_val(None)]),
                sym_row(true, vec![int_val(None), int_val(Some(7))]),
            ],
        );
        let out = encode_aggregate(&table, &group_by, &aggs).expect("grouped agg");
        assert_eq!(out.rows.len(), 4);
        let presences: Vec<bool> = out.rows.iter().map(|r| eval_z3_bool(&r.present)).collect();
        assert_eq!(presences, vec![true, false, true, false]);

        assert_eq!(schema_of(&out)[0], col_meta(Some("orders"), "k", SqlType::Int));
        assert_eq!(schema_of(&out)[1], col_meta(None, "cnt_all", SqlType::Int));

        let g0 = &out.rows[0];
        assert_int_val(&g0.vals[0], Some(10));
        assert_int_val(&g0.vals[1], Some(2));
        assert_int_val(&g0.vals[2], Some(2));
        assert_int_val(&g0.vals[3], Some(10));

        let g2 = &out.rows[2];
        assert_int_val(&g2.vals[0], None);
        assert_int_val(&g2.vals[1], Some(2));
        assert_int_val(&g2.vals[2], Some(1));
        assert_int_val(&g2.vals[3], Some(7));
    });
}

#[test]
fn group_only_aggregate_and_sum_type_mismatch() {
    with_z3_config(&Config::new(), || {
        let table = sym_table(
            vec![
                col_meta(Some("t"), "k", SqlType::Int),
                col_meta(None, "flag", SqlType::Bool),
                col_meta(None, "label", SqlType::Text),
            ],
            vec![
                sym_row(true, vec![int_val(Some(1)), bool_val(Some(true)), text_val(Some(0))]),
                sym_row(true, vec![int_val(Some(1)), bool_val(Some(false)), text_val(Some(1))]),
            ],
        );
        let group_only = encode_aggregate(&table, &[qref("t", "k")], &[])
            .expect("group-only aggregate must succeed");
        assert_eq!(group_only.rows.len(), 2);
        assert!(eval_z3_bool(&group_only.rows[0].present));
        assert!(!eval_z3_bool(&group_only.rows[1].present));
        assert_eq!(schema_of(&group_only), vec![col_meta(Some("t"), "k", SqlType::Int)]);

        for column in ["flag", "label"] {
            let sum = [agg(AggOp::of(AggFunc::Sum, uref(column)), "s")];
            assert_rejected_argument(&encode_aggregate(&table, &[], &sum));
        }
    });
}

#[test]
fn distinct_and_group_by_treat_equal_and_null_temporal_values_as_one_key() {
    with_z3_config(&Config::new(), || {
        let day = civil_date(2026, 11, 1);
        let instant = civil_timestamp(2026, 11, 1, 12);
        let table = sym_table(
            vec![
                col_meta(Some("t"), "d", SqlType::Date),
                col_meta(Some("t"), "ts", SqlType::Timestamp),
                col_meta(Some("t"), "tz", SqlType::TimestampTz),
            ],
            vec![
                sym_row(
                    true,
                    vec![date_val(Some(day)), timestamp_val(Some(instant)), timestamptz_val(None)],
                ),
                sym_row(
                    true,
                    vec![date_val(Some(day)), timestamp_val(Some(instant)), timestamptz_val(None)],
                ),
                sym_row(
                    true,
                    vec![date_val(None), timestamp_val(None), timestamptz_val(Some(instant))],
                ),
                sym_row(
                    true,
                    vec![date_val(None), timestamp_val(None), timestamptz_val(Some(instant))],
                ),
                sym_row(
                    true,
                    vec![
                        date_val(Some(Date::INFINITY)),
                        timestamp_val(Some(Timestamp::NEG_INFINITY)),
                        timestamptz_val(Some(Timestamp::INFINITY)),
                    ],
                ),
            ],
        );
        let distinct = encode_distinct(&table).expect("distinct over temporal columns");
        let presences: Vec<bool> = distinct.rows.iter().map(|r| eval_z3_bool(&r.present)).collect();
        assert_eq!(presences, vec![true, false, true, false, true]);

        let grouped = encode_aggregate(
            &table,
            &[qref("t", "d")],
            &[agg(AggOp::of(AggFunc::Count, qref("t", "ts")), "n")],
        )
        .expect("group by date");
        let presences: Vec<bool> = grouped.rows.iter().map(|r| eval_z3_bool(&r.present)).collect();
        assert_eq!(presences, vec![true, false, true, false, true]);
        assert_eq!(schema_of(&grouped)[0], col_meta(Some("t"), "d", SqlType::Date));
        assert_int_val(&grouped.rows[0].vals[1], Some(2));
        assert_int_val(&grouped.rows[2].vals[1], Some(0));

        for column in ["d", "ts", "tz"] {
            let sum = [agg(AggOp::of(AggFunc::Sum, uref(column)), "s")];
            assert_rejected_argument(&encode_aggregate(&table, &[], &sum));
        }
    });
}

#[test]
fn left_join_null_pads_temporal_right_columns_with_their_own_types() {
    with_z3_config(&Config::new(), || {
        let left = sym_table(
            vec![col_meta(Some("l"), "id", SqlType::Int)],
            vec![sym_row(true, vec![int_val(Some(1))])],
        );
        let empty_right = sym_table(
            vec![
                col_meta(Some("r"), "d", SqlType::Date),
                col_meta(Some("r"), "ts", SqlType::Timestamp),
                col_meta(Some("r"), "tz", SqlType::TimestampTz),
            ],
            Vec::new(),
        );
        let inputs = SymInputs::from([
            (TableName::public("l"), left),
            (TableName::public("r"), empty_right),
        ]);
        let plan = RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(RelationalExpression::Scan {
                table: TableName::public("l"),
                alias: None,
            }),
            right: Box::new(RelationalExpression::Scan {
                table: TableName::public("r"),
                alias: None,
            }),
            on: ScalarExpression::Literal(Literal::Bool(true)),
        };
        let out = encode_rel(&plan, &inputs, &TextDomain::from_plan(&plan)).expect("left join");
        let row = &out.rows[0];
        assert!(eval_z3_bool(&row.present));
        let right_types: Vec<SqlType> = row.vals[1..].iter().map(SymVal::sql_type).collect();
        assert_eq!(right_types, vec![SqlType::Date, SqlType::Timestamp, SqlType::TimestampTz]);
        assert!(row.vals[1..].iter().all(|val| eval_z3_bool(val.is_null())));
    });
}

fn typed_null_item(ty: SqlType, alias: &str) -> ProjectionItem {
    ProjectionItem {
        expr: ScalarExpression::Literal(Literal::TypedNull(ty)),
        alias: ColumnName::new(alias),
    }
}

fn single_column_inputs(presences: &[bool]) -> SymInputs {
    let rows = presences.iter().map(|&present| sym_row(present, vec![int_val(Some(7))])).collect();
    let table = sym_table(vec![col_meta(Some("t"), "id", SqlType::Int)], rows);
    SymInputs::from([(TableName::public("t"), table)])
}

fn scan_t() -> RelationalExpression {
    RelationalExpression::Scan { table: TableName::public("t"), alias: None }
}

#[test]
fn projected_typed_nulls_keep_their_types_and_untyped_null_defaults_to_text() {
    with_z3_config(&Config::new(), || {
        let typed = [
            (SqlType::Int, "i"),
            (SqlType::Bool, "b"),
            (SqlType::Text, "s"),
            (SqlType::Date, "d"),
            (SqlType::Timestamp, "ts"),
            (SqlType::TimestampTz, "tz"),
        ];
        let mut items: Vec<ProjectionItem> =
            typed.iter().map(|&(ty, alias)| typed_null_item(ty, alias)).collect();
        items.push(ProjectionItem {
            expr: ScalarExpression::Literal(Literal::Null),
            alias: ColumnName::new("untyped"),
        });
        let plan = RelationalExpression::Project { input: Box::new(scan_t()), items };
        let mut expected_types: Vec<SqlType> = typed.iter().map(|&(ty, _)| ty).collect();
        expected_types.push(SqlType::Text);

        for presences in [&[][..], &[true, true, false][..]] {
            let inputs = single_column_inputs(presences);
            let out = encode_rel(&plan, &inputs, &TextDomain::from_plan(&plan)).expect("project");
            let schema_types: Vec<SqlType> =
                out.schema.columns.iter().map(|meta| meta.ty.sql).collect();
            assert_eq!(schema_types, expected_types);
            assert!(out.schema.columns.iter().all(|meta| meta.qualifier.is_none()));
            assert_eq!(out.rows.len(), presences.len());
            for row in &out.rows {
                let row_types: Vec<SqlType> = row.vals.iter().map(SymVal::sql_type).collect();
                assert_eq!(row_types, expected_types);
                assert!(row.vals.iter().all(|val| eval_z3_bool(val.is_null())));
            }
        }
    });
}

#[test]
fn distinct_and_group_by_collapse_a_typed_null_column_into_one_row() {
    with_z3_config(&Config::new(), || {
        let project = RelationalExpression::Project {
            input: Box::new(scan_t()),
            items: vec![typed_null_item(SqlType::Date, "d")],
        };
        let distinct = RelationalExpression::Distinct { input: Box::new(project.clone()) };
        let grouped = RelationalExpression::Aggregate {
            input: Box::new(project),
            group_by: vec![uref("d")],
            aggregates: vec![
                agg(AggOp::count_star(), "n"),
                agg(AggOp::of(AggFunc::Count, uref("d")), "c"),
            ],
        };
        let duplicates = single_column_inputs(&[true, true, false, true]);
        let domain = TextDomain::from_plan(&grouped);

        let out = encode_rel(&distinct, &duplicates, &domain).expect("distinct");
        let presences: Vec<bool> = out.rows.iter().map(|r| eval_z3_bool(&r.present)).collect();
        assert_eq!(presences, vec![true, false, false, false]);
        assert_eq!(schema_of(&out), vec![col_meta(None, "d", SqlType::Date)]);

        let out = encode_rel(&grouped, &duplicates, &domain).expect("group by");
        let presences: Vec<bool> = out.rows.iter().map(|r| eval_z3_bool(&r.present)).collect();
        assert_eq!(presences, vec![true, false, false, false]);
        assert_eq!(schema_of(&out)[0], col_meta(None, "d", SqlType::Date));
        assert_eq!(out.rows[0].vals[0].sql_type(), SqlType::Date);
        assert!(eval_z3_bool(out.rows[0].vals[0].is_null()));
        assert_int_val(&out.rows[0].vals[1], Some(3));
        assert_int_val(&out.rows[0].vals[2], Some(0));

        let empty = single_column_inputs(&[]);
        assert!(encode_rel(&distinct, &empty, &domain).expect("empty distinct").rows.is_empty());
        assert!(encode_rel(&grouped, &empty, &domain).expect("empty group by").rows.is_empty());
    });
}

fn two_schema_orders_inputs(
    s1: &TableName,
    s2: &TableName,
    left_col: &str,
    right_col: Option<&str>,
) -> SymInputs {
    let left_table = sym_table_with_scopes(
        vec![col_meta_qualified(Some(s1.qualifier()), left_col, SqlType::Int)],
        BTreeSet::from([s1.qualifier()]),
        vec![sym_row(true, vec![int_val(Some(7))])],
    );
    let (right_schema, right_vals) = match right_col {
        Some(col) => (
            vec![col_meta_qualified(Some(s2.qualifier()), col, SqlType::Int)],
            vec![int_val(Some(7))],
        ),
        None => (Vec::new(), Vec::new()),
    };
    let right_table = sym_table_with_scopes(
        right_schema,
        BTreeSet::from([s2.qualifier()]),
        vec![sym_row(true, right_vals)],
    );
    SymInputs::from([(s1.clone(), left_table), (s2.clone(), right_table)])
}

fn single_item_project(
    input: RelationalExpression,
    col_ref: ColumnRef,
    alias: &str,
) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(input),
        items: vec![ProjectionItem {
            expr: ScalarExpression::Column(col_ref),
            alias: ColumnName::new(alias),
        }],
    }
}

#[test]
fn empty_column_table_join_tracks_scopes_for_ambiguity() {
    with_z3_config(&Config::new(), || {
        let s1 = TableName::qualified("s1", "orders");
        let s2 = TableName::qualified("s2", "orders");
        let inputs = two_schema_orders_inputs(&s1, &s2, "only_s1", None);
        let join = RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(RelationalExpression::Scan { table: s1.clone(), alias: None }),
            right: Box::new(RelationalExpression::Scan { table: s2.clone(), alias: None }),
            on: ScalarExpression::Literal(Literal::Bool(true)),
        };
        let ambig = ColumnRef::qualified(RelationName::new("orders"), ColumnName::new("only_s1"));
        let exact = ColumnRef::qualified(s1.clone(), ColumnName::new("only_s1"));

        let ambig_proj = single_item_project(join.clone(), ambig.clone(), "v");
        let err = encode_rel(&ambig_proj, &inputs, &TextDomain::from_plan(&ambig_proj))
            .expect_err("bare orders ref must be ambiguous when empty s2.orders is in scope");
        assert_eq!(err, SolverError::Ir(IrError::AmbiguousTable(RelationName::new("orders"))));

        let ambig_on = RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(RelationalExpression::Scan { table: s1, alias: None }),
            right: Box::new(RelationalExpression::Scan { table: s2, alias: None }),
            on: ScalarExpression::Binary {
                op: BinaryOp::Eq,
                left: Box::new(ScalarExpression::Column(ambig)),
                right: Box::new(ScalarExpression::Literal(Literal::Int(7))),
            },
        };
        let on_err = encode_rel(&ambig_on, &inputs, &TextDomain::from_plan(&ambig_on))
            .expect_err("ON clause must also detect ambiguous bare orders ref");
        assert_eq!(on_err, SolverError::Ir(IrError::AmbiguousTable(RelationName::new("orders"))));

        let ok_proj = single_item_project(join, exact, "v");
        let out =
            encode_rel(&ok_proj, &inputs, &TextDomain::from_plan(&ok_proj)).expect("3-part ok");
        assert!(out.schema.scopes.is_empty());
        assert_int_val(&out.rows[0].vals[0], Some(7));
    });
}

#[test]
fn aggregate_preserves_input_scopes_for_post_aggregate_project() {
    with_z3_config(&Config::new(), || {
        let s1 = TableName::qualified("s1", "orders");
        let s2 = TableName::qualified("s2", "orders");
        let inputs = two_schema_orders_inputs(&s1, &s2, "id", Some("id"));
        let s1_id = ColumnRef::qualified(s1.clone(), ColumnName::new("id"));
        let s2_id = ColumnRef::qualified(s2.clone(), ColumnName::new("id"));
        let join = RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(RelationalExpression::Scan { table: s1.clone(), alias: None }),
            right: Box::new(RelationalExpression::Scan { table: s2.clone(), alias: None }),
            on: ScalarExpression::Binary {
                op: BinaryOp::Eq,
                left: Box::new(ScalarExpression::Column(s1_id.clone())),
                right: Box::new(ScalarExpression::Column(s2_id)),
            },
        };
        let expected_scopes = BTreeSet::from([s1.qualifier(), s2.qualifier()]);
        let grouped = RelationalExpression::Aggregate {
            input: Box::new(join.clone()),
            group_by: vec![s1_id.clone()],
            aggregates: vec![agg(AggOp::count_star(), "cnt")],
        };
        assert_eq!(
            encode_rel(&grouped, &inputs, &TextDomain::from_plan(&grouped))
                .expect("grouped")
                .schema
                .scopes,
            expected_scopes
        );

        let ungrouped = RelationalExpression::Aggregate {
            input: Box::new(join),
            group_by: Vec::new(),
            aggregates: vec![agg(AggOp::count_star(), "cnt")],
        };
        assert_eq!(
            encode_rel(&ungrouped, &inputs, &TextDomain::from_plan(&ungrouped))
                .expect("ungrouped")
                .schema
                .scopes,
            expected_scopes
        );

        let ambig_ref = ColumnRef::qualified(RelationName::new("orders"), ColumnName::new("id"));
        let ambig_proj = single_item_project(grouped.clone(), ambig_ref, "id");
        let err = encode_rel(&ambig_proj, &inputs, &TextDomain::from_plan(&ambig_proj))
            .expect_err("post-aggregate Project must reject ambiguous bare orders.id");
        assert_eq!(err, SolverError::Ir(IrError::AmbiguousTable(RelationName::new("orders"))));

        let ok_proj = single_item_project(grouped, s1_id, "id");
        let out =
            encode_rel(&ok_proj, &inputs, &TextDomain::from_plan(&ok_proj)).expect("3-part ok");
        assert!(out.schema.scopes.is_empty());
        assert_int_val(&out.rows[0].vals[0], Some(7));
    });
}

fn assert_numeric_val(val: &SymVal, expected: Option<&str>) {
    let sym = val.as_numeric().expect("expected SymVal::Numeric");
    assert_eq!(eval_z3_bool(&sym.is_null), expected.is_none());
    if let Some(text) = expected {
        assert_numeric_eq(&sym.val, text);
    }
}

fn numeric_amounts(amounts: &[Option<&str>]) -> SymTable {
    let rows = amounts
        .iter()
        .enumerate()
        .map(|(idx, &amount)| {
            let key = i64::try_from(idx % 2).expect("small index");
            sym_row(true, vec![int_val(Some(key)), numeric_val(amount)])
        })
        .collect();
    let schema =
        vec![col_meta(Some("t"), "k", SqlType::Int), col_meta(Some("t"), "amt", SqlType::Numeric)];
    sym_table(schema, rows)
}

#[test]
fn numeric_sum_is_numeric_null_over_empty_input_and_keeps_duplicates() {
    with_z3_config(&Config::new(), || {
        let aggs = [
            agg(AggOp::of(AggFunc::Sum, uref("amt")), "total"),
            agg(AggOp::of(AggFunc::Count, uref("amt")), "n"),
        ];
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
    });
}

#[test]
fn numeric_sum_propagates_nan_and_opposite_infinities() {
    with_z3_config(&Config::new(), || {
        let sum = [agg(AggOp::of(AggFunc::Sum, uref("amt")), "total")];
        for (amounts, expected) in [
            (vec![Some("Infinity"), Some("1"), None], "Infinity"),
            (vec![Some("Infinity"), Some("-Infinity")], "NaN"),
            (vec![Some("NaN"), Some("-Infinity")], "NaN"),
        ] {
            let out = encode_aggregate(&numeric_amounts(&amounts), &[], &sum).expect("sum");
            assert_numeric_val(&out.rows[0].vals[0], Some(expected));
        }
    });
}

#[test]
fn distinct_and_group_by_treat_equal_numerics_and_nans_as_one_key() {
    with_z3_config(&Config::new(), || {
        let values =
            [Some("1"), Some("1.00"), Some("NaN"), Some("NaN"), None, None, Some("Infinity")];
        let rows = values.iter().map(|&value| sym_row(true, vec![numeric_val(value)])).collect();
        let table = sym_table(vec![col_meta(Some("t"), "v", SqlType::Numeric)], rows);
        let expected = vec![true, false, true, false, true, false, true];

        let distinct = encode_distinct(&table).expect("distinct over numerics");
        let presences: Vec<bool> = distinct.rows.iter().map(|r| eval_z3_bool(&r.present)).collect();
        assert_eq!(presences, expected);

        let grouped = encode_aggregate(&table, &[qref("t", "v")], &[agg(AggOp::count_star(), "n")])
            .expect("group by numeric");
        let presences: Vec<bool> = grouped.rows.iter().map(|r| eval_z3_bool(&r.present)).collect();
        assert_eq!(presences, expected);
        assert_int_val(&grouped.rows[2].vals[1], Some(2));
    });
}

#[test]
fn projected_numeric_arithmetic_and_left_join_padding_keep_the_numeric_type() {
    with_z3_config(&Config::new(), || {
        let inputs = SymInputs::from([(TableName::public("t"), numeric_amounts(&[Some("2.5")]))]);
        let project = RelationalExpression::Project {
            input: Box::new(scan_t()),
            items: vec![ProjectionItem {
                expr: ScalarExpression::Binary {
                    op: BinaryOp::Add,
                    left: Box::new(ScalarExpression::Column(uref("k"))),
                    right: Box::new(ScalarExpression::Column(uref("amt"))),
                },
                alias: ColumnName::new("shifted"),
            }],
        };
        let projected =
            encode_rel(&project, &inputs, &TextDomain::from_plan(&project)).expect("project");
        assert_eq!(schema_of(&projected)[0].ty.sql, SqlType::Numeric);
        assert_numeric_val(&projected.rows[0].vals[0], Some("2.5"));

        let right = RelationalExpression::Rename {
            input: Box::new(scan_t()),
            alias: RelationName::new("r"),
        };
        let join = RelationalExpression::Join {
            kind: JoinKind::Left,
            left: Box::new(scan_t()),
            right: Box::new(right),
            on: ScalarExpression::Literal(Literal::Bool(false)),
        };
        let joined = encode_rel(&join, &inputs, &TextDomain::from_plan(&join)).expect("left join");
        let padded = joined.rows.iter().find(|row| eval_z3_bool(&row.present)).expect("padded row");
        assert_numeric_val(&padded.vals[3], None);
    });
}

mod ordered_limit {
    use sqlws_ir::{LimitId, NullPlacement, OrderKey, OrderedLimit, SortDirection};
    use z3::{SatResult, Solver};

    use super::*;
    use crate::relational::limit::encode_limit;

    fn key(name: &str, direction: SortDirection, nulls: NullPlacement) -> OrderKey {
        OrderKey { expr: ScalarExpression::Column(uref(name)), direction, nulls }
    }

    fn limit(table: SymTable, keys: Vec<OrderKey>, count: u64) -> SymTable {
        let limit = OrderedLimit { id: LimitId(4), count, keys };
        encode_limit(table, &limit, &TextDomain::from_plans([])).unwrap()
    }

    fn visible(table: &SymTable) -> Vec<bool> {
        table.rows.iter().map(|row| eval_z3_bool(&row.present)).collect()
    }

    #[test]
    fn precisely_the_legal_subsets_of_a_tie_can_cross_the_cutoff() {
        let data = sym_table(
            vec![col_meta(None, "x", SqlType::Int)],
            [Some(2), Some(1), Some(2), None, Some(2), Some(0)]
                .into_iter()
                .map(|n| sym_row(n != Some(0), vec![int_val(n)]))
                .collect(),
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
        let data = sym_table(
            vec![col_meta(None, "x", SqlType::Int), col_meta(None, "y", SqlType::Bool)],
            vec![
                sym_row(true, vec![int_val(None), bool_val(Some(true))]),
                sym_row(true, vec![int_val(None), bool_val(Some(false))]),
                sym_row(true, vec![int_val(None), bool_val(Some(false))]),
                sym_row(true, vec![int_val(Some(7)), bool_val(None)]),
            ],
        );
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
        let data = sym_table(
            vec![col_meta(None, "x", SqlType::Numeric)],
            [Some("Infinity"), Some("0.5"), Some("NaN"), None, Some("-Infinity")]
                .into_iter()
                .map(|n| sym_row(true, vec![numeric_val(n)]))
                .collect(),
        );
        let keys = vec![key("x", SortDirection::Desc, NullPlacement::Last)];
        assert_eq!(
            visible(&limit(data.clone(), keys.clone(), 1)),
            [false, false, true, false, false]
        );
        assert_eq!(visible(&limit(data, keys, 2)), [true, false, true, false, false]);
    }

    #[test]
    fn distinct_eliminates_duplicates_before_limiting() {
        let data = sym_table(
            vec![col_meta(None, "x", SqlType::Int)],
            [1, 1, 2, 3].into_iter().map(|n| sym_row(true, vec![int_val(Some(n))])).collect(),
        );
        let keys = vec![key("x", SortDirection::Asc, NullPlacement::Last)];
        let out = limit(encode_distinct(&data).unwrap(), keys, 2);
        assert_eq!(visible(&out), [true, false, true, false]);
    }
}

#[test]
fn count_distinct_values_are_local_to_groups_and_skip_absent_occurrences() {
    let schema = vec![col_meta(None, "k", SqlType::Int), col_meta(None, "v", SqlType::Int)];
    let rows = [
        (false, None, Some(5)),
        (true, Some(1), Some(5)),
        (true, None, Some(5)),
        (true, Some(1), Some(5)),
        (true, None, Some(7)),
        (true, Some(2), None),
        (true, None, None),
    ]
    .into_iter()
    .map(|(present, k, v)| sym_row(present, vec![int_val(k), int_val(v)]))
    .collect();
    let operations = [
        agg(AggOp::distinct(AggFunc::Count, uref("v")), "n"),
        agg(AggOp::distinct(AggFunc::Count, uref("k")), "keys"),
        agg(AggOp::of(AggFunc::Count, uref("v")), "all_n"),
        agg(AggOp::of(AggFunc::Sum, uref("v")), "s"),
    ];
    let out = encode_aggregate(&sym_table(schema, rows), &[uref("k")], &operations).unwrap();
    let present: Vec<_> = out.rows.iter().filter(|r| eval_z3_bool(&r.present)).collect();
    assert_eq!(present.len(), 3);
    let expected = [
        [Some(1), Some(1), Some(1), Some(2), Some(10)],
        [None, Some(2), Some(0), Some(2), Some(12)],
        [Some(2), Some(0), Some(1), Some(0), None],
    ];
    for (row, values) in present.iter().zip(expected) {
        for (value, want) in row.vals.iter().zip(values) {
            assert_int_val(value, want);
        }
    }
}

#[test]
fn count_distinct_handles_empty_input_numeric_special_values_and_text_keys() {
    let schema = vec![col_meta(None, "a", SqlType::Numeric), col_meta(None, "b", SqlType::Text)];
    let ops = [
        agg(AggOp::distinct(AggFunc::Count, uref("a")), "na"),
        agg(AggOp::distinct(AggFunc::Count, uref("b")), "nb"),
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
    .into_iter()
    .map(|(a, b)| sym_row(true, vec![numeric_val(a), text_val(b)]))
    .collect();
    let out = encode_aggregate(&sym_table(schema, rows), &[], &ops).unwrap();
    assert_int_val(&out.rows[0].vals[0], Some(4));
    assert_int_val(&out.rows[0].vals[1], Some(2));
}
