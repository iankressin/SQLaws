use proptest::prelude::{BoxedStrategy, Just, Strategy, any};
use proptest::prop_oneof;
use proptest::sample::select;
use sqlws_ir::{
    BinaryOp, ColumnRef, Literal, Numeric, OutputColumn, OutputSchema, ScalarExpression, SqlType,
    UnaryOp,
};

use super::weighted_union;
use crate::fuzz::temporal_pool::{date_pool, timestamp_pool};
use crate::support::dsl::{bin, unary};

const TEMPORAL_TYPES: [SqlType; 3] = [SqlType::Date, SqlType::Timestamp, SqlType::TimestampTz];

const NUMERIC_LITERAL_TEXTS: [&str; 8] = ["0", "1", "-1", "0.5", "-0.5", "1.25", "-2.001", "10"];

type OperandPair = (ScalarExpression, ScalarExpression);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RefStyle {
    Qualified,
    PreferUnqualified,
}

pub(super) fn column_ref_for(
    schema: &OutputSchema,
    col: &OutputColumn,
    style: RefStyle,
) -> ColumnRef {
    let unique_name = schema.columns.iter().filter(|other| other.name == col.name).count() == 1;
    if style == RefStyle::PreferUnqualified && unique_name {
        return ColumnRef::unqualified(col.name.clone());
    }
    match &col.qualifier {
        Some(table) => ColumnRef::qualified(table.clone(), col.name.clone()),
        None => ColumnRef::unqualified(col.name.clone()),
    }
}

pub(super) fn col_ref_choices(schema: &OutputSchema, filter_ty: Option<SqlType>) -> Vec<ColumnRef> {
    let mut out = Vec::new();
    for col in &schema.columns {
        if filter_ty.is_some_and(|expected| col.ty.sql != expected) {
            continue;
        }
        let qualified = column_ref_for(schema, col, RefStyle::Qualified);
        let unqualified = column_ref_for(schema, col, RefStyle::PreferUnqualified);
        if unqualified != qualified {
            out.push(unqualified);
        }
        out.push(qualified);
    }
    out
}

pub(super) fn any_proj_expr_strategy(schema: &OutputSchema) -> BoxedStrategy<ScalarExpression> {
    let col_choices = col_ref_choices(schema, None);
    prop_oneof![
        4 => select(col_choices).prop_map(ScalarExpression::Column),
        3 => int_expr_strategy(schema, 2),
        numeric_weight(schema) => numeric_expr_strategy(schema, 2),
        2 => bool_expr_strategy(schema, 1),
        1 => literal_strategy(SqlType::Int),
        1 => literal_strategy(SqlType::Bool),
        1 => literal_strategy(SqlType::Text),
        1 => literal_strategy(SqlType::Opaque),
        1 => temporal_literal_strategy(),
        1 => Just(ScalarExpression::Literal(Literal::Null)),
    ]
    .boxed()
}

pub(super) fn numeric_weight(schema: &OutputSchema) -> u32 {
    if col_ref_choices(schema, Some(SqlType::Numeric)).is_empty() { 1 } else { 3 }
}

fn temporal_literal_strategy() -> BoxedStrategy<ScalarExpression> {
    prop_oneof![
        literal_strategy(SqlType::Date),
        literal_strategy(SqlType::Timestamp),
        literal_strategy(SqlType::TimestampTz),
    ]
    .boxed()
}

fn literal_strategy(ty: SqlType) -> BoxedStrategy<ScalarExpression> {
    let typed_null = Just(ScalarExpression::Literal(Literal::TypedNull(ty)));
    let Some(values) = value_literal_strategy(ty) else {
        return typed_null.boxed();
    };
    prop_oneof![
        6 => values,
        1 => typed_null,
    ]
    .boxed()
}

fn value_literal_strategy(ty: SqlType) -> Option<BoxedStrategy<ScalarExpression>> {
    let values = match ty {
        SqlType::Int => (-2_i64..=2_i64).prop_map(Literal::Int).boxed(),
        SqlType::Bool => any::<bool>().prop_map(Literal::Bool).boxed(),
        SqlType::Text => {
            select(vec!["a", "b", "s0"]).prop_map(|text| Literal::Text(text.to_owned())).boxed()
        }
        SqlType::Date => select(date_pool()).prop_map(Literal::Date).boxed(),
        SqlType::Timestamp => select(timestamp_pool()).prop_map(Literal::Timestamp).boxed(),
        SqlType::TimestampTz => select(timestamp_pool()).prop_map(Literal::TimestampTz).boxed(),
        SqlType::Numeric => select(numeric_literal_pool()).prop_map(Literal::Numeric).boxed(),
        SqlType::Opaque => return None,
    };
    Some(values.prop_map(ScalarExpression::Literal).boxed())
}

fn numeric_literal_pool() -> Vec<Numeric> {
    NUMERIC_LITERAL_TEXTS.iter().filter_map(|text| Numeric::parse_output(text).ok()).collect()
}

fn typed_leaf_strategy(schema: &OutputSchema, ty: SqlType) -> BoxedStrategy<ScalarExpression> {
    let cols = col_ref_choices(schema, Some(ty));
    let mut arms = vec![(1, literal_strategy(ty))];
    if !cols.is_empty() {
        arms.push((3, select(cols).prop_map(ScalarExpression::Column).boxed()));
    }
    weighted_union(arms)
}

pub(super) fn int_expr_strategy(
    schema: &OutputSchema,
    depth: u8,
) -> BoxedStrategy<ScalarExpression> {
    let leaf = typed_leaf_strategy(schema, SqlType::Int);
    if depth == 0 {
        return leaf;
    }
    let child = int_expr_strategy(schema, depth - 1);
    let neg = child.clone().prop_map(|expr| unary(UnaryOp::Neg, expr));
    let add =
        (child.clone(), child.clone()).prop_map(|(left, right)| bin(BinaryOp::Add, left, right));
    let sub = (child.clone(), child).prop_map(|(left, right)| bin(BinaryOp::Sub, left, right));
    prop_oneof![4 => leaf, 1 => neg, 1 => add, 1 => sub].boxed()
}

pub(super) fn numeric_expr_strategy(
    schema: &OutputSchema,
    depth: u8,
) -> BoxedStrategy<ScalarExpression> {
    let leaf = typed_leaf_strategy(schema, SqlType::Numeric);
    if depth == 0 {
        return leaf;
    }
    let child = numeric_expr_strategy(schema, depth - 1);
    let neg = child.clone().prop_map(|expr| unary(UnaryOp::Neg, expr));
    let op = prop_oneof![Just(BinaryOp::Add), Just(BinaryOp::Sub)];
    let binary = swappable_binary(op, (child, int_or_numeric_operand(schema, depth - 1)));
    prop_oneof![4 => leaf, 1 => neg, 2 => binary].boxed()
}

fn int_or_numeric_operand(schema: &OutputSchema, depth: u8) -> BoxedStrategy<ScalarExpression> {
    prop_oneof![
        2 => numeric_expr_strategy(schema, depth),
        1 => int_expr_strategy(schema, depth),
    ]
    .boxed()
}

fn with_optional_null(inner: BoxedStrategy<ScalarExpression>) -> BoxedStrategy<ScalarExpression> {
    prop_oneof![
        5 => inner,
        1 => Just(ScalarExpression::Literal(Literal::Null)),
    ]
    .boxed()
}

pub(super) fn predicate_strategy(
    schema: &OutputSchema,
    depth: u8,
) -> BoxedStrategy<ScalarExpression> {
    prop_oneof![
        7 => bool_expr_strategy(schema, depth),
        1 => Just(ScalarExpression::Literal(Literal::Null)),
    ]
    .boxed()
}

fn bool_expr_strategy(schema: &OutputSchema, depth: u8) -> BoxedStrategy<ScalarExpression> {
    let atom = bool_atom_strategy(schema);
    if depth == 0 {
        return atom;
    }
    let child = predicate_strategy(schema, depth - 1);
    let not_expr = child.clone().prop_map(|expr| unary(UnaryOp::Not, expr));
    let and_expr =
        (child.clone(), child.clone()).prop_map(|(left, right)| bin(BinaryOp::And, left, right));
    let or_expr = (child.clone(), child).prop_map(|(left, right)| bin(BinaryOp::Or, left, right));
    prop_oneof![4 => atom, 2 => not_expr, 2 => and_expr, 2 => or_expr].boxed()
}

fn bool_atom_strategy(schema: &OutputSchema) -> BoxedStrategy<ScalarExpression> {
    prop_oneof![
        3 => ordering_comparison_strategy(schema),
        3 => equality_comparison_strategy(schema),
        2 => null_check_strategy(schema),
        2 => typed_leaf_strategy(schema, SqlType::Bool),
    ]
    .boxed()
}

fn swappable_binary(
    op: impl Strategy<Value = BinaryOp> + 'static,
    operands: impl Strategy<Value = OperandPair> + 'static,
) -> BoxedStrategy<ScalarExpression> {
    (op, operands, any::<bool>())
        .prop_map(|(op, (first, second), swap)| {
            let (left, right) = if swap { (second, first) } else { (first, second) };
            bin(op, left, right)
        })
        .boxed()
}

fn ordering_op_strategy() -> BoxedStrategy<BinaryOp> {
    prop_oneof![Just(BinaryOp::Lt), Just(BinaryOp::Lte), Just(BinaryOp::Gt), Just(BinaryOp::Gte)]
        .boxed()
}

fn ordering_comparison_strategy(schema: &OutputSchema) -> BoxedStrategy<ScalarExpression> {
    let mut arms = vec![(3, int_pair(schema)), numeric_pair_arm(schema)];
    arms.extend(temporal_pair_arms(schema));
    swappable_binary(ordering_op_strategy(), weighted_union(arms))
}

fn equality_comparison_strategy(schema: &OutputSchema) -> BoxedStrategy<ScalarExpression> {
    let eq_op = prop_oneof![Just(BinaryOp::Eq), Just(BinaryOp::Neq)];
    let mut arms = vec![
        (3, int_pair(schema)),
        (2, leaf_pair(schema, SqlType::Text)),
        (2, leaf_pair(schema, SqlType::Bool)),
        numeric_pair_arm(schema),
    ];
    arms.extend(temporal_pair_arms(schema));
    arms.extend(opaque_pair_arm(schema));
    swappable_binary(eq_op, weighted_union(arms))
}

fn int_pair(schema: &OutputSchema) -> BoxedStrategy<OperandPair> {
    (int_expr_strategy(schema, 1), with_optional_null(int_expr_strategy(schema, 1))).boxed()
}

fn leaf_pair(schema: &OutputSchema, ty: SqlType) -> BoxedStrategy<OperandPair> {
    (typed_leaf_strategy(schema, ty), with_optional_null(typed_leaf_strategy(schema, ty))).boxed()
}

fn numeric_pair_arm(schema: &OutputSchema) -> (u32, BoxedStrategy<OperandPair>) {
    let pair =
        (numeric_expr_strategy(schema, 1), with_optional_null(int_or_numeric_operand(schema, 1)));
    (numeric_weight(schema), pair.boxed())
}

fn temporal_pair_arms(schema: &OutputSchema) -> Vec<(u32, BoxedStrategy<OperandPair>)> {
    TEMPORAL_TYPES
        .into_iter()
        .filter(|&ty| !col_ref_choices(schema, Some(ty)).is_empty())
        .map(|ty| (2, leaf_pair(schema, ty)))
        .collect()
}

fn opaque_pair_arm(schema: &OutputSchema) -> Option<(u32, BoxedStrategy<OperandPair>)> {
    let has_opaque_column = !col_ref_choices(schema, Some(SqlType::Opaque)).is_empty();
    has_opaque_column.then(|| (2, leaf_pair(schema, SqlType::Opaque)))
}

fn null_check_strategy(schema: &OutputSchema) -> BoxedStrategy<ScalarExpression> {
    let op = prop_oneof![Just(UnaryOp::IsNull), Just(UnaryOp::IsNotNull)];
    let cols = col_ref_choices(schema, None);
    let target = prop_oneof![
        4 => select(cols).prop_map(ScalarExpression::Column),
        1 => int_expr_strategy(schema, 1),
        1 => numeric_expr_strategy(schema, 1),
        1 => Just(ScalarExpression::Literal(Literal::Null)),
    ];
    (op, target).prop_map(|(op, expr)| ScalarExpression::Unary { op, expr: Box::new(expr) }).boxed()
}

pub(super) fn join_on_strategy(
    left_schema: &OutputSchema,
    right_schema: &OutputSchema,
    combined: &OutputSchema,
) -> BoxedStrategy<ScalarExpression> {
    let cross_pred = cross_table_predicate_strategy(left_schema, right_schema, combined);
    let general = predicate_strategy(combined, 1);
    let and_pred = (cross_pred.clone(), general.clone())
        .prop_map(|(left, right)| bin(BinaryOp::And, left, right));
    let or_pred = (cross_pred.clone(), general.clone())
        .prop_map(|(left, right)| bin(BinaryOp::Or, left, right));
    prop_oneof![
        3 => cross_pred,
        2 => and_pred,
        1 => or_pred,
        1 => general,
    ]
    .boxed()
}

fn cross_table_predicate_strategy(
    left_schema: &OutputSchema,
    right_schema: &OutputSchema,
    combined: &OutputSchema,
) -> BoxedStrategy<ScalarExpression> {
    let mut eq_pairs = Vec::new();
    let mut orderable_pairs = Vec::new();
    for l_col in &left_schema.columns {
        for r_col in &right_schema.columns {
            if l_col.ty.sql != r_col.ty.sql {
                continue;
            }
            let l_ref = column_ref_for(combined, l_col, RefStyle::Qualified);
            let r_ref = column_ref_for(combined, r_col, RefStyle::Qualified);
            eq_pairs.push((l_ref.clone(), r_ref.clone()));
            if l_col.ty.sql.is_orderable() {
                orderable_pairs.push((l_ref, r_ref));
            }
        }
    }
    let column_comparison = |(op, (left, right))| {
        bin(op, ScalarExpression::Column(left), ScalarExpression::Column(right))
    };
    let eq_op = prop_oneof![3 => Just(BinaryOp::Eq), 1 => Just(BinaryOp::Neq)];
    let eq_expr = (eq_op, select(eq_pairs)).prop_map(column_comparison);
    let ord_expr = (ordering_op_strategy(), select(orderable_pairs)).prop_map(column_comparison);
    prop_oneof![3 => eq_expr, 1 => ord_expr].boxed()
}
