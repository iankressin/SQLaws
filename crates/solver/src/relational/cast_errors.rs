use std::collections::BTreeSet;
use std::iter;

use sqlws_ir::{
    CaseBranch, JoinKind, Literal, OutputSchema, RelationalExpression, ScalarExpression, UnaryOp,
};
use z3::ast::Bool;

use crate::error::{Result, SolverError};
use crate::scalar::{ScalarCx, cast_error, eval_predicate, eval_scalar};
use crate::sym::{SymInputs, SymRow, SymTable};

use super::encode_rel;

/// One condition for each rounding cast in `plans` and each row that reaches it: the cast raises
/// an error on that row. Empty if the plans round nothing.
pub(crate) fn encode_cast_errors<'p>(
    plans: impl IntoIterator<Item = &'p RelationalExpression>,
    inputs: &SymInputs,
    cx: &ScalarCx<'_>,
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
            sources.push(encode_rel(&read, inputs, cx)?);
        }
        for cast in casts {
            let source = sources.iter().find(|source| cast.reads_columns_of(source));
            let source = source.ok_or_else(|| SolverError::invariant("cast without its rows"))?;
            errors.extend(cast.errors_on_rows(source, cx)?);
        }
    }
    Ok(errors)
}

/// A rounding cast and the `CASE` conditions that decide whether a row evaluates it.
struct RoundingCast<'e> {
    op: &'e UnaryOp,
    operand: &'e ScalarExpression,
    reach: Reach<'e>,
}

/// A row reaches a part of an expression when every `taken` condition is TRUE on it and no
/// `skipped` condition is.
#[derive(Clone, Default)]
struct Reach<'e> {
    taken: Vec<&'e ScalarExpression>,
    skipped: Vec<&'e ScalarExpression>,
}

impl RoundingCast<'_> {
    // PostgreSQL: computes an operand without columns while it plans the query, so a CASE
    // branch that no row reaches can still raise its error.
    fn reach(&self) -> Reach<'_> {
        if self.operand.columns().is_empty() { Reach::default() } else { self.reach.clone() }
    }

    fn reads_columns_of(&self, source: &SymTable) -> bool {
        let reach = self.reach();
        let mut read = iter::once(self.operand).chain(reach.taken).chain(reach.skipped);
        read.all(|expr| expr.columns().into_iter().all(|c| source.schema.resolve(c).is_ok()))
    }

    fn errors_on_rows(&self, table: &SymTable, cx: &ScalarCx<'_>) -> Result<Vec<Bool>> {
        let reach = self.reach();
        let mut errors = Vec::with_capacity(table.rows.len());
        for row in &table.rows {
            let value = eval_scalar(self.operand, &table.schema, &row.vals, cx)?;
            let mut reached = vec![row.present.clone()];
            for condition in &reach.taken {
                reached.push(eval_predicate(condition, &table.schema, &row.vals, cx)?);
            }
            for condition in &reach.skipped {
                reached.push(eval_predicate(condition, &table.schema, &row.vals, cx)?.not());
            }
            let reached = Bool::and(&reached);
            cx.times.require_in_range(&reached);
            // SQL: a bare NULL has no type, and a cast of NULL is NULL.
            let Some(value) = value else { continue };
            errors.push(Bool::and(&[&reached, &cast_error(self.op, &value)?]));
        }
        Ok(errors)
    }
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

fn rounding_casts(node: &RelationalExpression) -> Vec<RoundingCast<'_>> {
    let mut casts = Vec::new();
    for expr in node.expressions() {
        collect_casts(expr, &Reach::default(), &mut casts);
    }
    casts
}

// SQL: CASE evaluates a condition only when no earlier one is TRUE, and a value only when its
// own condition is TRUE as well.
fn collect_casts<'e>(
    expr: &'e ScalarExpression,
    reach: &Reach<'e>,
    casts: &mut Vec<RoundingCast<'e>>,
) {
    if let ScalarExpression::Case { branches, otherwise } = expr {
        let mut later = reach.clone();
        for CaseBranch { condition, value } in branches {
            collect_casts(condition, &later, casts);
            let mut chosen = later.clone();
            chosen.taken.push(condition);
            collect_casts(value, &chosen, casts);
            later.skipped.push(condition);
        }
        return collect_casts(otherwise, &later, casts);
    }
    if let ScalarExpression::Unary { op, expr: operand } = expr
        && matches!(op, UnaryOp::CastToInt | UnaryOp::CastToNumeric(_))
    {
        casts.push(RoundingCast { op, operand, reach: reach.clone() });
    }
    for child in expr.children() {
        collect_casts(child, reach, casts);
    }
}

fn every_pair(left: RelationalExpression, right: RelationalExpression) -> RelationalExpression {
    let on = ScalarExpression::Literal(Literal::Bool(true));
    let (left, right) = (Box::new(left), Box::new(right));
    RelationalExpression::Join { kind: JoinKind::Inner, left, right, on }
}
