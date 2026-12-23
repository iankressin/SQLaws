mod division;

use sqlws_ir::{
    BinaryOp, Literal, OutputSchema, Quotient, ScalarExpression, SortDirection, UnaryOp,
};
use z3::ast::{Bool, Int};

use crate::error::{Result, SolverError};
use crate::sym::{
    Nullable, SymBool, SymInt, SymNumeric, SymNumericVal, SymVal, numeric_literal_val, val_at,
};
use crate::text_domain::TextDomain;
use crate::z3_ops::z3_or;

pub(crate) use division::Divisors;
use division::{Divisions, Whole};

/// What an expression reads besides the values of its row.
pub(crate) struct ScalarDomain<'a> {
    text: &'a TextDomain,
    pub(crate) divisions: Divisions<'a>,
}

impl<'a> ScalarDomain<'a> {
    pub(crate) fn new(text: &'a TextDomain, divisors: &'a Divisors) -> Self {
        Self { text, divisions: Divisions::new(divisors) }
    }
}

pub(crate) fn eval_scalar(
    expr: &ScalarExpression,
    schema: &OutputSchema,
    vals: &[SymVal],
    domain: &ScalarDomain<'_>,
) -> Result<Option<SymVal>> {
    match expr {
        ScalarExpression::Column(col_ref) => {
            Ok(Some(val_at(vals, schema.position(col_ref)?)?.clone()))
        }
        ScalarExpression::Literal(lit) => eval_literal(lit, domain.text),
        ScalarExpression::Parameter(parameter) => {
            Ok(Some(crate::encode::parameter_value(*parameter)))
        }
        ScalarExpression::Unary { op, expr: inner } => {
            eval_unary(*op, eval_scalar(inner, schema, vals, domain)?.as_ref())
        }
        ScalarExpression::Binary { op, left, right } => {
            let left_val = eval_scalar(left, schema, vals, domain)?;
            let right_val = eval_scalar(right, schema, vals, domain)?;
            eval_binary(*op, left_val.as_ref(), right_val.as_ref(), domain)
        }
    }
}

// SQL: 3-valued logic: WHERE and JOIN ON treat UNKNOWN (NULL) as FALSE and filter out the row.
pub(crate) fn eval_predicate(
    expr: &ScalarExpression,
    schema: &OutputSchema,
    vals: &[SymVal],
    domain: &ScalarDomain<'_>,
) -> Result<Bool> {
    let Some(val) = eval_scalar(expr, schema, vals, domain)? else {
        return Ok(Bool::from_bool(false));
    };
    Ok(val.as_bool()?.is_true())
}

fn eval_literal(lit: &Literal, text_domain: &TextDomain) -> Result<Option<SymVal>> {
    Ok(match lit {
        Literal::Null => None,
        Literal::TypedNull(ty) => Some(SymVal::null_of_type(*ty)),
        Literal::Int(value) => Some(SymVal::Int(int_literal(*value))),
        Literal::Bool(value) => Some(SymVal::Bool(SymBool::non_null(Bool::from_bool(*value)))),
        Literal::Text(text) => {
            let id = text_domain.id_for_literal(text).ok_or_else(|| {
                SolverError::invariant(format!("text literal '{text}' is missing from text domain"))
            })?;
            Some(SymVal::Text(int_literal(id)))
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

fn eval_unary(op: UnaryOp, val: Option<&SymVal>) -> Result<Option<SymVal>> {
    // SQL: IS NULL and IS NOT NULL always evaluate to 2-valued TRUE or FALSE, never NULL.
    let is_null = || val.map_or_else(|| Bool::from_bool(true), |v| v.is_null().clone());
    Ok(Some(match op {
        UnaryOp::IsNull => SymVal::Bool(SymBool::non_null(is_null())),
        UnaryOp::IsNotNull => SymVal::Bool(SymBool::non_null(is_null().not())),
        UnaryOp::Not => SymVal::Bool(coerce_bool(val)?.kleene_not()),
        UnaryOp::Neg => eval_negation(val)?,
    }))
}

fn eval_negation(val: Option<&SymVal>) -> Result<SymVal> {
    if let Some(SymVal::Numeric(sym)) = val {
        return Ok(SymVal::Numeric(sym.map(SymNumericVal::negate)));
    }
    let sym_int = val.map_or_else(|| Ok(SymInt::null()), |v| v.as_int().cloned())?;
    Ok(SymVal::Int(sym_int.map(Int::unary_minus)))
}

fn eval_binary(
    op: BinaryOp,
    l: Option<&SymVal>,
    r: Option<&SymVal>,
    domain: &ScalarDomain<'_>,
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
        BinaryOp::Like | BinaryOp::ILike => SymVal::Bool(eval_pattern(op, l, r, domain.text)?),
        BinaryOp::Add => eval_arithmetic(l, r, Arithmetic::Add)?,
        BinaryOp::Sub => eval_arithmetic(l, r, Arithmetic::Sub)?,
        BinaryOp::Coalesce => eval_coalesce(l, r)?,
        BinaryOp::Div(Quotient::Integer) => {
            eval_whole_division(l, r, Whole::Quotient, &domain.divisions)?
        }
        BinaryOp::Rem => eval_whole_division(l, r, Whole::Remainder, &domain.divisions)?,
        BinaryOp::Div(Quotient::Numeric { scale }) => {
            eval_numeric_division(l, r, scale, &domain.divisions)?
        }
        BinaryOp::NullIf => return eval_null_if(l, r),
    }))
}

fn eval_coalesce(first: Option<&SymVal>, fallback: Option<&SymVal>) -> Result<SymVal> {
    let (Some(first), Some(fallback)) = (first, fallback) else {
        return Ok(first.or(fallback).cloned().unwrap_or_else(|| SymVal::Text(SymInt::null())));
    };
    first.require_same_type(fallback)?;
    let take = first.is_null();
    let ordered = |old: &SymInt| fallback.as_int_orderable().map(|new| SymInt::ite(take, new, old));
    Ok(match first {
        SymVal::Int(old) => SymVal::Int(ordered(old)?),
        SymVal::Date(old) => SymVal::Date(ordered(old)?),
        SymVal::Timestamp(old) => SymVal::Timestamp(ordered(old)?),
        SymVal::TimestampTz(old) => SymVal::TimestampTz(ordered(old)?),
        SymVal::Text(old) => SymVal::Text(SymInt::ite(take, fallback.as_text()?, old)),
        SymVal::Numeric(old) => SymVal::Numeric(SymNumeric::ite(take, fallback.as_numeric()?, old)),
        SymVal::Bool(old) => {
            let new = fallback.as_bool()?;
            SymVal::Bool(SymBool {
                is_null: Bool::and(&[take, &new.is_null]),
                val: take.ite(&new.val, &old.val),
            })
        }
        SymVal::Opaque(old) => {
            let SymVal::Opaque(new) = fallback else {
                return Err(SolverError::invariant("expected an opaque COALESCE fallback"));
            };
            SymVal::Opaque(SymInt::ite(take, new, old))
        }
    })
}

// SQL: NULLIF returns its first operand, or NULL if `=` is true for both.
fn eval_null_if(value: Option<&SymVal>, guard: Option<&SymVal>) -> Result<Option<SymVal>> {
    let Some(value) = value else { return Ok(guard.map(|v| SymVal::null_of_type(v.sql_type()))) };
    let Some(guard) = guard else { return Ok(Some(value.clone())) };
    let value =
        if guard.is_numeric() { SymVal::Numeric(value.to_numeric()?) } else { value.clone() };
    let equal = eval_eq(Some(&value), Some(guard))?.is_true();
    SymVal::ite(&equal, &SymVal::null_of_type(value.sql_type()), &value).map(Some)
}

fn eval_whole_division(
    left: Option<&SymVal>,
    right: Option<&SymVal>,
    op: Whole,
    divisions: &Divisions<'_>,
) -> Result<SymVal> {
    let (Some(left), Some(right)) = (left, right) else { return Ok(SymVal::Int(SymInt::null())) };
    divisions.integers(op, left.as_int()?, right.as_int()?).map(SymVal::Int)
}

fn eval_numeric_division(
    left: Option<&SymVal>,
    right: Option<&SymVal>,
    scale: u16,
    divisions: &Divisions<'_>,
) -> Result<SymVal> {
    let value = match NumericOperands::detect(left, right)? {
        Some(NumericOperands::Pair(left, right)) => divisions.numerics(scale, &left, &right)?,
        Some(NumericOperands::UntypedNull) | None => SymNumeric::null(),
    };
    Ok(SymVal::Numeric(value))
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

    // PostgreSQL: orders numerics as -Infinity < finite values < Infinity < NaN.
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

    // SQL: comparisons and arithmetic evaluate to NULL when an operand is NULL.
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

// SQL: ordering comparisons and arithmetic evaluate to NULL (UNKNOWN) when an operand is NULL.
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
    val.map_or_else(|| Ok(SymBool::null()), |v| v.as_bool().cloned())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod coalesce_tests {
    use super::{eval_binary, eval_coalesce};
    use crate::test_support::*;

    #[test]
    fn symbolic_null_flag_selects_the_fallback_independently_of_the_payload() {
        let text = TextDomain::from_plans([]);
        let domain = ScalarDomain::new(&text, &EXACT);
        let first = SymVal::Int(SymInt {
            is_null: Bool::new_const("x_null"),
            val: Int::new_const("x_val"),
        });
        let zero = int_val(Some(0));
        let result =
            eval_binary(BinaryOp::Coalesce, Some(&first), Some(&zero), &domain).unwrap().unwrap();
        assert_unsat([first.is_null().clone(), result.is_not_distinct_from(&zero).unwrap().not()]);
        assert_unsat([first.is_null().not(), result.is_not_distinct_from(&first).unwrap().not()]);
    }

    #[test]
    fn selects_the_first_non_null_value_without_changing_its_type() {
        for (first, fallback, expected) in [
            (None, None, text_val(None)),
            (None, Some(int_val(Some(3))), int_val(Some(3))),
            (Some(text_val(Some(7))), None, text_val(Some(7))),
            (Some(text_val(None)), Some(text_val(Some(4))), text_val(Some(4))),
            (Some(bool_val(Some(false))), Some(bool_val(Some(true))), bool_val(Some(false))),
            (Some(bool_val(None)), Some(bool_val(Some(true))), bool_val(Some(true))),
            (Some(bool_val(None)), Some(bool_val(None)), bool_val(None)),
            (Some(numeric_val(None)), Some(numeric_val(Some("0"))), numeric_val(Some("0"))),
            (
                Some(numeric_val(Some("NaN"))),
                Some(numeric_val(Some("0"))),
                numeric_val(Some("NaN")),
            ),
        ] {
            let value = eval_coalesce(first.as_ref(), fallback.as_ref()).unwrap();
            assert_same_val(&value, &expected);
        }
        assert!(eval_coalesce(Some(&numeric_val(None)), Some(&int_val(Some(0)))).is_err());
    }
}
