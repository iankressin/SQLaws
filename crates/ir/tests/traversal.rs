use sqlws_ir::{
    AggOp, AggregateExpression, BinaryOp, ColumnName, ColumnRef, JoinKind, LimitId, Literal,
    NullPlacement, OrderKey, OrderedLimit, ProjectionItem, RelationName, RelationalExpression,
    ScalarExpression, SortDirection, TableName, UnaryOp,
};

fn scan(table: &str) -> RelationalExpression {
    RelationalExpression::Scan { table: TableName::public(table), alias: None }
}

fn column(name: &str) -> ScalarExpression {
    ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new(name)))
}

fn int(value: i64) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Int(value))
}

fn eq(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    ScalarExpression::binary(BinaryOp::Eq, left, right)
}

fn filter(input: RelationalExpression, predicate: ScalarExpression) -> RelationalExpression {
    RelationalExpression::Filter { input: Box::new(input), predicate }
}

fn join(
    kind: JoinKind,
    left: RelationalExpression,
    right: RelationalExpression,
) -> RelationalExpression {
    RelationalExpression::Join {
        kind,
        left: Box::new(left),
        right: Box::new(right),
        on: eq(column("a"), column("b")),
    }
}

fn limit(input: RelationalExpression, count: u64) -> RelationalExpression {
    let key =
        OrderKey { expr: column("k"), direction: SortDirection::Asc, nulls: NullPlacement::Last };
    RelationalExpression::Limit {
        input: Box::new(input),
        limit: OrderedLimit { id: LimitId(0), count, keys: vec![key] },
    }
}

fn aggregate(input: RelationalExpression, group_by: &[&str]) -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(input),
        group_by: group_by
            .iter()
            .map(|name| ColumnRef::unqualified(ColumnName::new(*name)))
            .collect(),
        aggregates: vec![AggregateExpression {
            op: AggOp::count_star(),
            alias: ColumnName::new("n"),
        }],
    }
}

fn project(input: RelationalExpression, exprs: Vec<ScalarExpression>) -> RelationalExpression {
    let items = exprs
        .into_iter()
        .enumerate()
        .map(|(index, expr)| ProjectionItem { expr, alias: ColumnName::new(format!("c{index}")) })
        .collect();
    RelationalExpression::Project { input: Box::new(input), items }
}

fn rename(input: RelationalExpression, alias: &str) -> RelationalExpression {
    RelationalExpression::Rename { input: Box::new(input), alias: RelationName::new(alias) }
}

#[test]
fn plan_nodes_visit_every_input_in_pre_order() {
    let plan = rename(
        limit(
            project(filter(join(JoinKind::Left, scan("a"), scan("b")), int(1)), vec![column("x")]),
            2,
        ),
        "r",
    );
    let names: Vec<_> =
        plan.scanned_tables().into_iter().map(|table| table.name().as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(plan.nodes().len(), 7);
    assert_eq!(plan.inputs().len(), 1);
    assert!(matches!(plan.nodes()[5], RelationalExpression::Scan { .. }));
    let scalars: Vec<_> = plan.scalar_nodes().into_iter().map(ToString::to_string).collect();
    assert_eq!(scalars, ["k", "x", "1", "a = b", "a", "b"]);
}

#[test]
fn map_inputs_rebuilds_only_the_children() {
    let plan = join(JoinKind::Inner, scan("a"), scan("b"));
    let renamed = plan.clone().map_inputs(|input| rename(input, "r"));
    assert_eq!(renamed.inputs(), [&rename(scan("a"), "r"), &rename(scan("b"), "r")]);
    assert_eq!(renamed.expressions(), plan.expressions());
    assert_eq!(scan("a").map_inputs(|input| rename(input, "r")), scan("a"));
}

#[test]
fn max_rows_follows_sql_cardinality() {
    let one = aggregate(scan("a"), &[]);
    let cases = [
        (scan("a"), None),
        (one.clone(), Some(1)),
        (aggregate(scan("a"), &["g"]), None),
        (aggregate(limit(scan("a"), 3), &["g"]), Some(3)),
        (limit(scan("a"), 2), Some(2)),
        (limit(one.clone(), 5), Some(1)),
        (filter(rename(one.clone(), "r"), int(1)), Some(1)),
        (join(JoinKind::Inner, one.clone(), limit(scan("b"), 0)), Some(0)),
        (join(JoinKind::Left, one.clone(), limit(scan("b"), 0)), Some(1)),
        (join(JoinKind::Inner, one.clone(), scan("b")), None),
        (join(JoinKind::Semi, one.clone(), scan("b")), Some(1)),
        (join(JoinKind::Anti, scan("a"), one), None),
    ];
    for (plan, rows) in cases {
        assert_eq!(plan.max_rows(), rows, "{plan}");
    }
}

#[test]
fn scalar_helpers_split_conjuncts_and_map_columns() {
    let predicate = ScalarExpression::binary(
        BinaryOp::And,
        eq(column("a"), int(1)),
        ScalarExpression::binary(
            BinaryOp::And,
            ScalarExpression::unary(UnaryOp::Not, column("b")),
            ScalarExpression::binary(BinaryOp::Or, column("c"), column("a")),
        ),
    );
    let parts: Vec<_> = predicate.conjuncts().into_iter().map(ToString::to_string).collect();
    assert_eq!(parts, ["a = 1", "NOT b", "c OR a"]);
    let columns: Vec<_> = predicate.columns().into_iter().map(|c| c.column.as_str()).collect();
    assert_eq!(columns, ["a", "b", "c", "a"]);
    let renamed = predicate.try_map_columns::<()>(&mut |c| Ok(column(&format!("t_{}", c.column))));
    assert_eq!(
        renamed.map(|e| e.to_string()),
        Ok("(t_a = 1) AND ((NOT t_b) AND (t_c OR t_a))".to_owned())
    );
    assert_eq!(predicate.try_map_columns(&mut |_| Err("stop")), Err("stop"));
    assert_eq!(int(1).children(), Vec::<&ScalarExpression>::new());
}
