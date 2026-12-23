use std::collections::BTreeSet;

use sqlws_ir::{JoinKind, Literal, OutputSchema, RelationalExpression, ScalarExpression, UnaryOp};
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
