use std::collections::BTreeSet;

use sqlws_ir::{
    BinaryOp, JoinKind, Literal, OutputSchema, RelationalExpression, ScalarExpression, UnaryOp,
};
use z3::ast::Bool;

use crate::error::{Result, SolverError};
use crate::scalar::{cast_error, eval_scalar};
use crate::sym::{SymInputs, SymRow, SymTable};
use crate::text_domain::TextDomain;

use super::encode_rel;

/// One condition for each rounding cast in `plans` and each row that reaches it: the cast raises
/// an error on that row. Empty if the plans round nothing.
pub(crate) fn encode_cast_errors<'p>(
    plans: impl IntoIterator<Item = &'p RelationalExpression>,
    inputs: &SymInputs,
    text_domain: &TextDomain,
) -> Result<Vec<Bool>> {
    let mut seen = BTreeSet::new();
    let mut errors = Vec::new();
    for node in plans.into_iter().flat_map(RelationalExpression::nodes) {
        let casts = rounding_casts(node);
        if casts.is_empty() || !seen.insert(node) {
            continue;
        }
        let mut sources = vec![constant_row()];
        for read in rows_read(node) {
            sources.push(encode_rel(&read, inputs, text_domain)?);
        }
        for (op, operand) in casts {
            let source = sources.iter().find(|source| has_columns_of(source, operand));
            let source = source.ok_or_else(|| SolverError::invariant("cast without its rows"))?;
            errors.extend(errors_on_rows(op, operand, source, text_domain)?);
        }
    }
    Ok(errors)
}

/// One condition for each table row that the probe of an axiom tests and each rounding cast that
/// the test evaluates on every row: the cast raises an error on that row.
// PostgreSQL: a CHECK condition that raises an error refuses the row.
pub(crate) fn encode_condition_errors(
    probe: &RelationalExpression,
    inputs: &SymInputs,
    text_domain: &TextDomain,
) -> Result<Vec<Bool>> {
    let mut errors = Vec::new();
    for node in probe.nodes() {
        let RelationalExpression::Filter { input, predicate } = node else { continue };
        if !matches!(input.as_ref(), RelationalExpression::Scan { .. }) {
            continue;
        }
        let Some(condition) = required_condition(predicate) else { continue };
        let casts = unconditional_casts(condition);
        if casts.is_empty() {
            continue;
        }
        let source = encode_rel(input, inputs, text_domain)?;
        for (op, operand) in casts {
            errors.extend(errors_on_rows(op, operand, &source, text_domain)?);
        }
    }
    Ok(errors)
}

/// The condition `p` of a filter that keeps the rows where `p` is false, written
/// `p IS NOT NULL AND NOT p`.
fn required_condition(filter: &ScalarExpression) -> Option<&ScalarExpression> {
    if let ScalarExpression::Binary { op: BinaryOp::And, left, right } = filter
        && let ScalarExpression::Unary { op: UnaryOp::IsNotNull, expr: known } = left.as_ref()
        && let ScalarExpression::Unary { op: UnaryOp::Not, expr: negated } = right.as_ref()
        && known == negated
    {
        return Some(known);
    }
    None
}

// PostgreSQL: evaluates every operand of a strict operator, but may skip operands of AND, OR and
// COALESCE, and folds an operator with a constant NULL before it reads a row.
fn unconditional_casts(condition: &ScalarExpression) -> Vec<(UnaryOp, &ScalarExpression)> {
    if condition.nodes().into_iter().any(is_null_literal) {
        return Vec::new();
    }
    let mut casts = Vec::new();
    let mut pending = vec![condition];
    while let Some(node) = pending.pop() {
        casts.extend(rounding_cast(node));
        let skips = matches!(
            node,
            ScalarExpression::Binary {
                op: BinaryOp::And | BinaryOp::Or | BinaryOp::Coalesce | BinaryOp::When,
                ..
            }
        );
        if !skips {
            pending.extend(node.children());
        }
    }
    casts
}

fn is_null_literal(expr: &ScalarExpression) -> bool {
    matches!(expr, ScalarExpression::Literal(literal) if literal.is_null())
}

fn errors_on_rows(
    op: UnaryOp,
    operand: &ScalarExpression,
    table: &SymTable,
    text_domain: &TextDomain,
) -> Result<Vec<Bool>> {
    let mut errors = Vec::with_capacity(table.rows.len());
    for row in &table.rows {
        let value = eval_scalar(operand, &table.schema, &row.vals, text_domain)?;
        // SQL: a bare NULL has no type, and a cast of NULL is NULL.
        let Some(value) = value else { continue };
        errors.push(Bool::and(&[&row.present, &cast_error(op, &value)?]));
    }
    Ok(errors)
}

fn has_columns_of(source: &SymTable, operand: &ScalarExpression) -> bool {
    operand.columns().into_iter().all(|column| source.schema.resolve(column).is_ok())
}

// PostgreSQL: evaluates an operand without columns while it plans the query, before it reads a row.
fn constant_row() -> SymTable {
    let row = SymRow { present: Bool::from_bool(true), vals: Vec::new() };
    SymTable { schema: OutputSchema::from_columns(Vec::new()), rows: vec![row] }
}

/// The relations whose rows `node` can evaluate an expression on, the narrowest first.
fn rows_read(node: &RelationalExpression) -> Vec<RelationalExpression> {
    let mut inputs: Vec<_> = node.inputs().into_iter().map(before_limit).cloned().collect();
    // PostgreSQL: a hash or merge join computes a key from one side for every row of that side,
    // even if the other side is empty. An operand that reads both sides needs a pair of rows.
    if let [left, right] = inputs.as_slice() {
        inputs.push(every_pair(left.clone(), right.clone()));
    }
    inputs
}

// PostgreSQL: computes the SELECT list before it sorts, so also on the rows that LIMIT removes.
fn before_limit(mut input: &RelationalExpression) -> &RelationalExpression {
    while let RelationalExpression::Limit { input: limited, .. } = input {
        input = limited;
    }
    input
}

fn rounding_casts(node: &RelationalExpression) -> Vec<(UnaryOp, &ScalarExpression)> {
    let evaluated = node.expressions().into_iter().flat_map(ScalarExpression::nodes);
    evaluated.filter_map(rounding_cast).collect()
}

fn rounding_cast(expr: &ScalarExpression) -> Option<(UnaryOp, &ScalarExpression)> {
    if let ScalarExpression::Unary { op, expr } = expr
        && matches!(op, UnaryOp::CastToInt | UnaryOp::CastToNumeric(_))
    {
        return Some((*op, expr));
    }
    None
}

fn every_pair(left: RelationalExpression, right: RelationalExpression) -> RelationalExpression {
    let on = ScalarExpression::Literal(Literal::Bool(true));
    let (left, right) = (Box::new(left), Box::new(right));
    RelationalExpression::Join { kind: JoinKind::Inner, left, right, on }
}
