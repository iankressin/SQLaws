use proptest::option;
use proptest::prelude::{BoxedStrategy, Just, Strategy, any};
use proptest::prop_oneof;
use proptest::sample::select;
use proptest::strategy::Union;

use crate::fuzz::temporal_pool::{civil_step_pool, date_pool, timestamp_pool, total_field_pool};
use crate::support::prelude::*;

const TEMPORAL_TYPES: [SqlType; 3] = [SqlType::Date, SqlType::Timestamp, SqlType::TimestampTz];

const NUMERIC_LITERAL_TEXTS: [&str; 8] = ["0", "1", "-1", "0.5", "-0.5", "1.25", "-2.001", "10"];

type OperandPair = (ScalarExpression, ScalarExpression);

type ExprStrategy = BoxedStrategy<ScalarExpression>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RefStyle {
    Qualified,
    PreferUnqualified,
}

pub(super) fn column_ref(schema: &OutputSchema, col: &OutputColumn, style: RefStyle) -> ColumnRef {
    let unique_name = schema.resolve_unqualified(&col.name).is_ok();
    match &col.qualifier {
        Some(table) if style == RefStyle::Qualified || !unique_name => {
            ColumnRef::qualified(table.clone(), col.name.clone())
        }
        Some(_) | None => ColumnRef::unqualified(col.name.clone()),
    }
}

pub(super) fn col_ref_choices(schema: &OutputSchema, filter_ty: Option<SqlType>) -> Vec<ColumnRef> {
    let typed = schema.columns.iter().filter(|col| filter_ty.is_none_or(|ty| col.ty.sql == ty));
    let refs = typed.flat_map(|col| {
        let qualified = column_ref(schema, col, RefStyle::Qualified);
        let unqualified = column_ref(schema, col, RefStyle::PreferUnqualified);
        (unqualified != qualified).then_some(unqualified).into_iter().chain([qualified])
    });
    refs.collect()
}

pub(super) fn any_proj_expr_strategy(schema: &OutputSchema) -> ExprStrategy {
    let col_choices = col_ref_choices(schema, None);
    prop_oneof![
        4 => select(col_choices).prop_map(ScalarExpression::Column),
        3 => int_expr_strategy(schema, 2),
        numeric_weight(schema) => numeric_proj_expr_strategy(schema),
        2 => bool_expr_strategy(schema, 1), 2 => case_strategy(schema),
        1 => literal_strategy(SqlType::Int), 1 => literal_strategy(SqlType::Bool),
        1 => literal_strategy(SqlType::Text), 1 => literal_strategy(SqlType::Opaque),
        1 => Union::new(TEMPORAL_TYPES.map(|ty| typed_leaf_strategy(schema, ty))),
        1 => Just(null_lit()),
    ]
    .boxed()
}

pub(super) fn numeric_weight(schema: &OutputSchema) -> u32 {
    if col_ref_choices(schema, Some(SqlType::Numeric)).is_empty() { 1 } else { 3 }
}

fn literal_strategy(ty: SqlType) -> ExprStrategy {
    let typed_null = Just(typed_null_lit(ty));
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
        SqlType::Opaque => return typed_null.boxed(),
    };
    prop_oneof![6 => values.prop_map(ScalarExpression::Literal), 1 => typed_null].boxed()
}

fn numeric_literal_pool() -> Vec<Numeric> {
    NUMERIC_LITERAL_TEXTS.iter().filter_map(|text| Numeric::parse_output(text).ok()).collect()
}

fn typed_leaf_strategy(schema: &OutputSchema, ty: SqlType) -> ExprStrategy {
    let cols = col_ref_choices(schema, Some(ty));
    let mut arms = vec![(1, literal_strategy(ty))];
    if !cols.is_empty() {
        arms.push((3, select(cols).prop_map(ScalarExpression::Column).boxed()));
    }
    let stamps = col_ref_choices(schema, Some(SqlType::Timestamp));
    let time_ops = time_ops_from_timestamp(ty);
    if !stamps.is_empty() && !time_ops.is_empty() {
        let computed = (select(time_ops), select(stamps))
            .prop_map(|(op, column)| unary(UnaryOp::Time(op), ScalarExpression::Column(column)));
        arms.push((2, computed.boxed()));
    }
    Union::new_weighted(arms).boxed()
}

fn time_ops_from_timestamp(result: SqlType) -> Vec<TimeOp> {
    match result {
        SqlType::Date => vec![TimeOp::ToDate],
        SqlType::Timestamp => civil_step_pool().into_iter().map(TimeOp::Map).collect(),
        SqlType::TimestampTz => vec![TimeOp::ToTimestampTz],
        SqlType::Numeric => total_field_pool().into_iter().map(TimeOp::Extract).collect(),
        SqlType::Int | SqlType::Bool | SqlType::Text | SqlType::Opaque => Vec::new(),
    }
}

pub(super) fn int_expr_strategy(schema: &OutputSchema, depth: u8) -> ExprStrategy {
    let leaf = typed_leaf_strategy(schema, SqlType::Int);
    if depth == 0 {
        return leaf;
    }
    let child = int_expr_strategy(schema, depth - 1);
    let neg = child.clone().prop_map(|expr| unary(UnaryOp::Neg, expr));
    let plus = (child.clone(), child.clone()).prop_map(|(left, right)| add(left, right));
    let minus = (child.clone(), child).prop_map(|(left, right)| sub(left, right));
    let times = (leaf.clone(), leaf.clone()).prop_map(|(left, right)| mul(left, right));
    let rounded = typed_leaf_strategy(schema, SqlType::Numeric)
        .prop_map(|expr| unary(UnaryOp::CastToInt, expr));
    prop_oneof![4 => leaf, 1 => neg, 1 => plus, 1 => minus, 1 => times, 1 => rounded].boxed()
}

pub(super) fn numeric_proj_expr_strategy(schema: &OutputSchema) -> ExprStrategy {
    with_optional_product(schema, numeric_expr_strategy(schema, 2))
}

pub(super) fn numeric_expr_strategy(schema: &OutputSchema, depth: u8) -> ExprStrategy {
    let leaf = typed_leaf_strategy(schema, SqlType::Numeric);
    if depth == 0 {
        return leaf;
    }
    let child = numeric_expr_strategy(schema, depth - 1);
    let neg = child.clone().prop_map(|expr| unary(UnaryOp::Neg, expr));
    let op = prop_oneof![Just(BinaryOp::Add), Just(BinaryOp::Sub)];
    let binary = swappable_binary(op, (child.clone(), int_or_numeric_operand(schema, depth - 1)));
    let factor = literal_strategy(SqlType::Numeric);
    let scaled = swappable_binary(Just(BinaryOp::Mul), (int_or_numeric_operand(schema, 0), factor));
    let rounded = (select(rounding_typmods()), child)
        .prop_map(|(typmod, expr)| unary(UnaryOp::CastToNumeric(typmod), expr));
    prop_oneof![4 => leaf, 1 => neg, 2 => binary, 1 => scaled, 1 => rounded].boxed()
}

// DuckDB: a product of two numeric columns can need 36 of the 38 digits a DECIMAL holds, so it
// never feeds an expression that would add digits.
fn with_optional_product(schema: &OutputSchema, other: ExprStrategy) -> ExprStrategy {
    let factors = (numeric_expr_strategy(schema, 0), int_or_numeric_operand(schema, 0));
    let product = swappable_binary(Just(BinaryOp::Mul), factors);
    prop_oneof![4 => other, 1 => product].boxed()
}

// DuckDB: DECIMAL has at most 38 digits. The oracle's inputs have at most 18, so no generated cast
// raises an error.
fn rounding_typmods() -> Vec<NumericTypmod> {
    (0..=2).filter_map(|scale| NumericTypmod::new(38, scale).ok()).collect()
}

fn case_strategy(schema: &OutputSchema) -> ExprStrategy {
    let condition = predicate_strategy(schema, 0);
    // DuckDB: rounds CASE values of different scales to one of them, so give all twelve digits.
    let one_scale = typed_leaf_strategy(schema, SqlType::Numeric)
        .prop_map(|value| add(value, numeric_lit("0.000000000001")))
        .boxed();
    let values = [
        typed_leaf_strategy(schema, SqlType::Int),
        typed_leaf_strategy(schema, SqlType::Bool),
        one_scale,
    ];
    let of_type = move |value: ExprStrategy| {
        let nullable = with_optional_null(value.clone());
        let later = option::of((condition.clone(), nullable.clone()));
        ((condition.clone(), value), later, nullable)
    };
    Union::new(values.map(of_type))
        .prop_map(|(first, later, otherwise)| {
            let branches = [first].into_iter().chain(later);
            let branches = branches.map(|(condition, value)| CaseBranch { condition, value });
            ScalarExpression::Case { branches: branches.collect(), otherwise: Box::new(otherwise) }
        })
        .boxed()
}

fn int_or_numeric_operand(schema: &OutputSchema, depth: u8) -> ExprStrategy {
    prop_oneof![2 => numeric_expr_strategy(schema, depth), 1 => int_expr_strategy(schema, depth)]
        .boxed()
}

fn with_optional_null(inner: ExprStrategy) -> ExprStrategy {
    prop_oneof![5 => inner, 1 => Just(null_lit())].boxed()
}

pub(super) fn predicate_strategy(schema: &OutputSchema, depth: u8) -> ExprStrategy {
    prop_oneof![7 => bool_expr_strategy(schema, depth), 1 => Just(null_lit())].boxed()
}

fn bool_expr_strategy(schema: &OutputSchema, depth: u8) -> ExprStrategy {
    let atom = prop_oneof![
        3 => ordering_comparison_strategy(schema), 3 => equality_comparison_strategy(schema),
        2 => null_check_strategy(schema), 2 => typed_leaf_strategy(schema, SqlType::Bool),
    ]
    .boxed();
    if depth == 0 {
        return atom;
    }
    let child = predicate_strategy(schema, depth - 1);
    let not_expr = child.clone().prop_map(|expr| unary(UnaryOp::Not, expr));
    let and_expr = (child.clone(), child.clone()).prop_map(|(left, right)| and(left, right));
    let or_expr = (child.clone(), child).prop_map(|(left, right)| or(left, right));
    prop_oneof![4 => atom, 2 => not_expr, 2 => and_expr, 2 => or_expr].boxed()
}

fn swappable_binary(
    op: impl Strategy<Value = BinaryOp> + 'static,
    operands: impl Strategy<Value = OperandPair> + 'static,
) -> ExprStrategy {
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

fn ordering_comparison_strategy(schema: &OutputSchema) -> ExprStrategy {
    let mut arms = vec![(3, int_pair(schema)), numeric_pair_arm(schema)];
    arms.extend(temporal_pair_arms(schema));
    swappable_binary(ordering_op_strategy(), Union::new_weighted(arms).boxed())
}

fn equality_comparison_strategy(schema: &OutputSchema) -> ExprStrategy {
    let eq_op = prop_oneof![Just(BinaryOp::Eq), Just(BinaryOp::Neq)];
    let mut arms = vec![
        (3, int_pair(schema)),
        (2, leaf_pair(schema, SqlType::Text)),
        (2, leaf_pair(schema, SqlType::Bool)),
        numeric_pair_arm(schema),
    ];
    arms.extend(temporal_pair_arms(schema));
    if !col_ref_choices(schema, Some(SqlType::Opaque)).is_empty() {
        arms.push((2, leaf_pair(schema, SqlType::Opaque)));
    }
    swappable_binary(eq_op, Union::new_weighted(arms).boxed())
}

fn int_pair(schema: &OutputSchema) -> BoxedStrategy<OperandPair> {
    (int_expr_strategy(schema, 1), with_optional_null(int_expr_strategy(schema, 1))).boxed()
}

fn leaf_pair(schema: &OutputSchema, ty: SqlType) -> BoxedStrategy<OperandPair> {
    (typed_leaf_strategy(schema, ty), with_optional_null(typed_leaf_strategy(schema, ty))).boxed()
}

fn numeric_pair_arm(schema: &OutputSchema) -> (u32, BoxedStrategy<OperandPair>) {
    let first = with_optional_product(schema, numeric_expr_strategy(schema, 1));
    let pair = (first, with_optional_null(int_or_numeric_operand(schema, 1)));
    (numeric_weight(schema), pair.boxed())
}

/// Pairs of each temporal type that a column has or that a cast of a `timestamp` column gives.
fn temporal_pair_arms(schema: &OutputSchema) -> Vec<(u32, BoxedStrategy<OperandPair>)> {
    let stamps = col_ref_choices(schema, Some(SqlType::Timestamp));
    TEMPORAL_TYPES
        .into_iter()
        .filter(|&ty| !stamps.is_empty() || !col_ref_choices(schema, Some(ty)).is_empty())
        .map(|ty| (2, leaf_pair(schema, ty)))
        .collect()
}

fn null_check_strategy(schema: &OutputSchema) -> ExprStrategy {
    let op = prop_oneof![Just(UnaryOp::IsNull), Just(UnaryOp::IsNotNull)];
    let cols = col_ref_choices(schema, None);
    let target = prop_oneof![
        4 => select(cols).prop_map(ScalarExpression::Column), 1 => int_expr_strategy(schema, 1),
        1 => numeric_expr_strategy(schema, 1), 1 => Just(null_lit()),
    ];
    (op, target).prop_map(|(op, expr)| unary(op, expr)).boxed()
}

pub(super) fn join_on_strategy(
    left_schema: &OutputSchema,
    right_schema: &OutputSchema,
    combined: &OutputSchema,
) -> ExprStrategy {
    let cross_pred = cross_table_predicate_strategy(left_schema, right_schema, combined);
    let general = predicate_strategy(combined, 1);
    let and_pred = (cross_pred.clone(), general.clone()).prop_map(|(left, right)| and(left, right));
    let or_pred = (cross_pred.clone(), general.clone()).prop_map(|(left, right)| or(left, right));
    prop_oneof![3 => cross_pred, 2 => and_pred, 1 => or_pred, 1 => general].boxed()
}

fn cross_table_predicate_strategy(
    left_schema: &OutputSchema,
    right_schema: &OutputSchema,
    combined: &OutputSchema,
) -> ExprStrategy {
    let mut eq_pairs = Vec::new();
    let mut orderable_pairs = Vec::new();
    for l_col in &left_schema.columns {
        for r_col in &right_schema.columns {
            if l_col.ty.sql != r_col.ty.sql {
                continue;
            }
            let l_ref = column_ref(combined, l_col, RefStyle::Qualified);
            let r_ref = column_ref(combined, r_col, RefStyle::Qualified);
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
