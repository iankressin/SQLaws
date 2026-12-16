use std::collections::BTreeSet;

use sqlws_ir::{
    BinaryOp, Literal, ScalarExpression, SortDirection, SqlType, TableQualifier, UnaryOp,
};
use z3::ast::{Bool, Int};

use crate::error::{Result, SolverError};
use crate::sym::{
    Nullable, SymBool, SymColMeta, SymInt, SymNumeric, SymNumericVal, SymVal, numeric_literal_val,
    resolve_in_schema,
};
use crate::text_domain::TextDomain;
use crate::z3_ops::z3_or;

pub(crate) fn infer_expr_type(
    expr: &ScalarExpression,
    schema: &[SymColMeta],
    scopes: &BTreeSet<TableQualifier>,
) -> Result<Option<SqlType>> {
    match expr {
        ScalarExpression::Column(col_ref) => {
            let idx = resolve_in_schema(schema, scopes, col_ref)?;
            let meta = schema.get(idx).ok_or_else(|| {
                SolverError::invariant(format!("column index {idx} out of bounds"))
            })?;
            Ok(Some(meta.ty))
        }
        ScalarExpression::Literal(lit) => Ok(lit.sql_type()),
        ScalarExpression::Unary { op, expr: inner } => Ok(Some(match op {
            UnaryOp::IsNull | UnaryOp::IsNotNull | UnaryOp::Not => SqlType::Bool,
            UnaryOp::Neg => arithmetic_type(&[inner], schema, scopes)?,
        })),
        ScalarExpression::Binary { op, left, right } => Ok(Some(match op {
            BinaryOp::And
            | BinaryOp::Or
            | BinaryOp::Eq
            | BinaryOp::Neq
            | BinaryOp::TextBefore
            | BinaryOp::Like
            | BinaryOp::ILike
            | BinaryOp::Lt
            | BinaryOp::Lte
            | BinaryOp::Gt
            | BinaryOp::Gte => SqlType::Bool,
            BinaryOp::Add | BinaryOp::Sub => arithmetic_type(&[left, right], schema, scopes)?,
        })),
    }
}

fn arithmetic_type(
    operands: &[&ScalarExpression],
    schema: &[SymColMeta],
    scopes: &BTreeSet<TableQualifier>,
) -> Result<SqlType> {
    for operand in operands {
        if infer_expr_type(operand, schema, scopes)? == Some(SqlType::Numeric) {
            return Ok(SqlType::Numeric);
        }
    }
    Ok(SqlType::Int)
}

pub(crate) fn eval_scalar(
    expr: &ScalarExpression,
    schema: &[SymColMeta],
    scopes: &BTreeSet<TableQualifier>,
    vals: &[SymVal],
    text_domain: &TextDomain,
) -> Result<Option<SymVal>> {
    match expr {
        ScalarExpression::Column(col_ref) => {
            let idx = resolve_in_schema(schema, scopes, col_ref)?;
            let val = vals.get(idx).ok_or_else(|| {
                SolverError::invariant(format!(
                    "column index {idx} out of bounds for row with {} columns",
                    vals.len()
                ))
            })?;
            Ok(Some(val.clone()))
        }
        ScalarExpression::Literal(lit) => eval_literal(lit, text_domain),
        ScalarExpression::Unary { op, expr: inner } => {
            eval_unary(*op, eval_scalar(inner, schema, scopes, vals, text_domain)?)
        }
        ScalarExpression::Binary { op, left, right } => {
            let left_val = eval_scalar(left, schema, scopes, vals, text_domain)?;
            let right_val = eval_scalar(right, schema, scopes, vals, text_domain)?;
            eval_binary(*op, left_val.as_ref(), right_val.as_ref(), text_domain)
        }
    }
}

// SQL 3-valued logic: WHERE and JOIN ON treat UNKNOWN (NULL) as FALSE and filter out the row.
pub(crate) fn eval_predicate(
    expr: &ScalarExpression,
    schema: &[SymColMeta],
    scopes: &BTreeSet<TableQualifier>,
    vals: &[SymVal],
    text_domain: &TextDomain,
) -> Result<Bool> {
    let Some(val) = eval_scalar(expr, schema, scopes, vals, text_domain)? else {
        return Ok(Bool::from_bool(false));
    };
    Ok(val.as_bool()?.is_true())
}

fn eval_literal(lit: &Literal, text_domain: &TextDomain) -> Result<Option<SymVal>> {
    Ok(match lit {
        Literal::Null => None,
        Literal::TypedNull(ty) => Some(SymVal::null_of_type(*ty)),
        Literal::Int(value) => Some(SymVal::Int(SymInt::non_null(Int::from_i64(*value)))),
        Literal::Bool(value) => Some(SymVal::Bool(SymBool::non_null(Bool::from_bool(*value)))),
        Literal::Text(text) => {
            let id = text_domain.id_for_literal(text).ok_or_else(|| {
                SolverError::invariant(format!("text literal '{text}' is missing from text domain"))
            })?;
            Some(SymVal::Text(SymInt::non_null(Int::from_i64(id))))
        }
        Literal::Date(date) => Some(SymVal::Date(int_literal(date.days().into()))),
        Literal::Timestamp(timestamp) => Some(SymVal::Timestamp(int_literal(timestamp.micros()))),
        Literal::TimestampTz(timestamp) => {
            Some(SymVal::TimestampTz(int_literal(timestamp.micros())))
        }
        Literal::Numeric(value) => {
            Some(SymVal::Numeric(SymNumeric::non_null(numeric_literal_val(value)?)))
        }
    })
}

fn int_literal(value: i64) -> SymInt {
    SymInt::non_null(Int::from_i64(value))
}

fn eval_unary(op: UnaryOp, val: Option<SymVal>) -> Result<Option<SymVal>> {
    Ok(Some(match op {
        // SQL IS NULL and IS NOT NULL always evaluate to 2-valued TRUE or FALSE, never NULL.
        UnaryOp::IsNull => {
            let is_null =
                val.as_ref().map_or_else(|| Bool::from_bool(true), |v| v.is_null().clone());
            SymVal::Bool(SymBool::non_null(is_null))
        }
        UnaryOp::IsNotNull => {
            let is_null =
                val.as_ref().map_or_else(|| Bool::from_bool(true), |v| v.is_null().clone());
            SymVal::Bool(SymBool::non_null(is_null.not()))
        }
        UnaryOp::Not => SymVal::Bool(coerce_bool(val.as_ref())?.kleene_not()),
        UnaryOp::Neg => eval_negation(val)?,
    }))
}

fn eval_negation(val: Option<SymVal>) -> Result<SymVal> {
    if let Some(SymVal::Numeric(sym)) = &val {
        return Ok(SymVal::Numeric(Nullable {
            is_null: sym.is_null.clone(),
            val: sym.val.negate(),
        }));
    }
    let sym_int = match val {
        Some(v) => v.as_int()?.clone(),
        None => SymInt::null(),
    };
    Ok(SymVal::Int(SymInt { is_null: sym_int.is_null, val: sym_int.val.unary_minus() }))
}

fn eval_binary(
    op: BinaryOp,
    l: Option<&SymVal>,
    r: Option<&SymVal>,
    domain: &TextDomain,
) -> Result<Option<SymVal>> {
    Ok(Some(match op {
        BinaryOp::And => SymVal::Bool(coerce_bool(l)?.kleene_and(&coerce_bool(r)?)),
        BinaryOp::Or => SymVal::Bool(coerce_bool(l)?.kleene_or(&coerce_bool(r)?)),
        BinaryOp::Eq => SymVal::Bool(eval_eq(l, r)?),
        BinaryOp::Neq => SymVal::Bool(eval_eq(l, r)?.kleene_not()),
        BinaryOp::Lt => SymVal::Bool(eval_ordering(l, r, Comparison::Lt)?),
        BinaryOp::Lte => SymVal::Bool(eval_ordering(l, r, Comparison::Lte)?),
        BinaryOp::Gt => SymVal::Bool(eval_ordering(l, r, Comparison::Gt)?),
        BinaryOp::Gte => SymVal::Bool(eval_ordering(l, r, Comparison::Gte)?),
        BinaryOp::TextBefore => {
            SymVal::Bool(eval_int_binary(l, r, SymVal::as_text, SymBool::null, |a, b| a.lt(b))?)
        }
        BinaryOp::Like | BinaryOp::ILike => SymVal::Bool(eval_pattern(op, l, r, domain)?),
        BinaryOp::Add => eval_arithmetic(l, r, Arithmetic::Add)?,
        BinaryOp::Sub => eval_arithmetic(l, r, Arithmetic::Sub)?,
    }))
}

fn eval_pattern(
    op: BinaryOp,
    left: Option<&SymVal>,
    right: Option<&SymVal>,
    domain: &TextDomain,
) -> Result<SymBool> {
    let (Some(value), Some(pattern)) = (left, right) else {
        return Ok(SymBool::null());
    };
    let text = value.as_text()?;
    let source = pattern
        .as_text()?
        .val
        .as_i64()
        .ok_or_else(|| SolverError::invariant("pattern must have a fixed literal ID"))?;
    let tests = domain
        .matching(op, source)?
        .iter()
        .map(|&(lo, hi)| {
            if lo == hi {
                return text.val.eq(Int::from_i64(lo));
            }
            Bool::and(&[text.val.ge(Int::from_i64(lo)), text.val.le(Int::from_i64(hi))])
        })
        .collect::<Vec<_>>();
    Ok(SymBool { is_null: text.is_null.clone(), val: z3_or(&tests) })
}

#[derive(Clone, Copy)]
enum Comparison {
    Lt,
    Lte,
    Gt,
    Gte,
}

impl Comparison {
    fn ints(self, left: &Int, right: &Int) -> Bool {
        match self {
            Self::Lt => left.lt(right),
            Self::Lte => left.le(right),
            Self::Gt => left.gt(right),
            Self::Gte => left.ge(right),
        }
    }

    // PostgreSQL orders numerics as -Infinity < finite values < Infinity < NaN.
    fn numerics(self, left: &SymNumericVal, right: &SymNumericVal) -> Bool {
        let (kind_order, finite_order) = match self {
            Self::Lt => (left.kind.lt(&right.kind), left.finite.lt(&right.finite)),
            Self::Lte => (left.kind.lt(&right.kind), left.finite.le(&right.finite)),
            Self::Gt => (left.kind.gt(&right.kind), left.finite.gt(&right.finite)),
            Self::Gte => (left.kind.gt(&right.kind), left.finite.ge(&right.finite)),
        };
        let same_kind = left.kind.eq(&right.kind);
        Bool::or(&[&kind_order, &Bool::and(&[&same_kind, &finite_order])])
    }
}

#[derive(Clone, Copy)]
enum Arithmetic {
    Add,
    Sub,
}

impl Arithmetic {
    fn ints(self, left: &Int, right: &Int) -> Int {
        match self {
            Self::Add => left + right,
            Self::Sub => left - right,
        }
    }

    fn numerics(self, left: &SymNumericVal, right: &SymNumericVal) -> SymNumericVal {
        match self {
            Self::Add => left.add(right),
            Self::Sub => left.sub(right),
        }
    }
}

enum NumericOperands {
    UntypedNull,
    Pair(SymNumeric, SymNumeric),
}

impl NumericOperands {
    fn detect(left: Option<&SymVal>, right: Option<&SymVal>) -> Result<Option<Self>> {
        if !left.into_iter().chain(right).any(SymVal::is_numeric) {
            return Ok(None);
        }
        let (Some(left), Some(right)) = (left, right) else {
            return Ok(Some(Self::UntypedNull));
        };
        Ok(Some(Self::Pair(left.to_numeric()?, right.to_numeric()?)))
    }

    // SQL comparisons and arithmetic evaluate to NULL when an operand is NULL.
    fn combine<T>(
        self,
        null: fn() -> Nullable<T>,
        op: impl FnOnce(&SymNumericVal, &SymNumericVal) -> T,
    ) -> Nullable<T> {
        match self {
            Self::UntypedNull => null(),
            Self::Pair(left, right) => Nullable {
                is_null: Bool::or(&[&left.is_null, &right.is_null]),
                val: op(&left.val, &right.val),
            },
        }
    }
}

/// Whether `left` sorts strictly before `right` in `direction`, ignoring NULLs.
pub(crate) fn sorts_before(
    direction: SortDirection,
    left: &SymVal,
    right: &SymVal,
) -> Result<Bool> {
    match direction {
        SortDirection::Asc => sort_less(left, right),
        SortDirection::Desc => sort_less(right, left),
    }
}

pub(crate) fn sort_less(left: &SymVal, right: &SymVal) -> Result<Bool> {
    if let (SymVal::Text(l), SymVal::Text(r)) = (left, right) {
        return Ok(l.val.lt(&r.val));
    }
    if let (SymVal::Bool(l), SymVal::Bool(r)) = (left, right) {
        return Ok(Bool::and(&[&l.val.not(), &r.val]));
    }
    Ok(eval_ordering(Some(left), Some(right), Comparison::Lt)?.val)
}

fn eval_ordering(
    left: Option<&SymVal>,
    right: Option<&SymVal>,
    comparison: Comparison,
) -> Result<SymBool> {
    if let Some(operands) = NumericOperands::detect(left, right)? {
        return Ok(operands.combine(SymBool::null, |l, r| comparison.numerics(l, r)));
    }
    if let (Some(left), Some(right)) = (left, right) {
        left.require_same_type(right)?;
    }
    eval_int_binary(left, right, SymVal::as_int_orderable, SymBool::null, |l, r| {
        comparison.ints(l, r)
    })
}

fn eval_arithmetic(
    left: Option<&SymVal>,
    right: Option<&SymVal>,
    arithmetic: Arithmetic,
) -> Result<SymVal> {
    if let Some(operands) = NumericOperands::detect(left, right)? {
        let result = operands.combine(SymNumeric::null, |l, r| arithmetic.numerics(l, r));
        return Ok(SymVal::Numeric(result));
    }
    let result =
        eval_int_binary(left, right, SymVal::as_int, SymInt::null, |l, r| arithmetic.ints(l, r))?;
    Ok(SymVal::Int(result))
}

fn eval_eq(left: Option<&SymVal>, right: Option<&SymVal>) -> Result<SymBool> {
    if let Some(operands) = NumericOperands::detect(left, right)? {
        return Ok(operands.combine(SymBool::null, SymNumericVal::equals));
    }
    let (Some(left), Some(right)) = (left, right) else {
        return Ok(SymBool::null());
    };
    left.sql_eq(right)
}

// SQL ordering comparisons and arithmetic evaluate to NULL (UNKNOWN) when an operand is NULL.
fn eval_int_binary<T>(
    left: Option<&SymVal>,
    right: Option<&SymVal>,
    operand: fn(&SymVal) -> Result<&SymInt>,
    null: fn() -> Nullable<T>,
    op: impl FnOnce(&Int, &Int) -> T,
) -> Result<Nullable<T>> {
    let left_int = left.map(operand).transpose()?;
    let right_int = right.map(operand).transpose()?;
    let (Some(left_int), Some(right_int)) = (left_int, right_int) else {
        return Ok(null());
    };
    let val = op(&left_int.val, &right_int.val);
    Ok(Nullable { is_null: Bool::or(&[&left_int.is_null, &right_int.is_null]), val })
}

fn coerce_bool(val: Option<&SymVal>) -> Result<SymBool> {
    match val {
        Some(v) => Ok(v.as_bool()?.clone()),
        None => Ok(SymBool::null()),
    }
}

#[cfg(test)]
mod tests;
