mod filter;
mod optional;
mod ratio;

use std::fmt;
use std::rc::Rc;

use sqlparser::ast::{Expr, ObjectNamePart, Spanned, Value, ValueWithSpan};
use sqlparser::tokenizer::Span;
use sqlws_ir::numeric::MAX_SCALE;
use sqlws_ir::{
    BinaryOp, ColumnName, Literal, Numeric, OutputSchema, ProjectionItem, Quotient,
    RelationalExpression, ScalarExpression, SqlType, ZeroDivisorSite, expression_type,
};
use sqlws_laws::LawError;

use super::aggregate::SelectAggregates;
use super::cast::ConstantOperand;
use super::cast_type::{CastTarget, CastType};
use super::expr::ExprCx;
use super::integer::{ColumnSource, IntegerResult, NumberForm, ProjectionType, Reading};
use super::operators::{DivisionOp, OperatorKind, binary_operator};
use super::rewrite::unwrap_nested;
use super::scope::BoundColumn;
use super::select::{BoundProjection, unknown_item};
use super::{Lowerer, Result, integer};
use crate::error::FrontendError;

/// A quotient that `PostgreSQL` computes and sqlws cannot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct UnknownQuotient {
    pub(crate) expression: String,
    pub(crate) reason: Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Unknown {
    Scale,
    IntegerWidth,
    PartialCount,
    Name,
}

impl fmt::Display for Unknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Scale => {
                "the number of decimal places of an operand is unknown, and PostgreSQL rounds by it"
            }
            Self::IntegerWidth => {
                "its type depends on whether an integer column is integer or bigint"
            }
            Self::PartialCount => "its numerator is a filtered or scaled count",
            Self::Name => "it has no name (add an alias with AS)",
        })
    }
}

#[derive(Clone, Debug)]
struct Operands {
    numerator: ScalarExpression,
    denominator: ScalarExpression,
    null_if: Option<ScalarExpression>,
}

impl Operands {
    fn each(&self) -> impl Iterator<Item = &ScalarExpression> {
        [&self.numerator, &self.denominator].into_iter().chain(&self.null_if)
    }

    fn try_map(
        &self,
        mut f: impl FnMut(&ScalarExpression) -> Result<ScalarExpression>,
    ) -> Result<Self> {
        Ok(Self {
            numerator: f(&self.numerator)?,
            denominator: f(&self.denominator)?,
            null_if: self.null_if.as_ref().map(f).transpose()?,
        })
    }
}

/// A division that the frontend has read. Its span is its key.
#[derive(Clone, Debug)]
pub(super) struct Division {
    expression: String,
    operands: Operands,
    pub(super) ty: SqlType,
    pub(super) number: NumberForm,
    pub(super) value: Result<ScalarExpression, Rc<UnknownQuotient>>,
}

impl Division {
    fn computes(&self, expr: &ScalarExpression) -> bool {
        self.value.as_ref().is_ok_and(|value| value == expr)
    }

    pub(super) fn into_item(self, alias: Option<ColumnName>) -> BoundProjection {
        let Self { expression, ty, number, value, .. } = self;
        let named = alias.is_some();
        // PostgreSQL: names an expression `?column?` if the query does not.
        let alias = alias.unwrap_or_else(|| ColumnName::new("?column?"));
        let value = if named {
            value
        } else {
            value.and(Err(Rc::new(UnknownQuotient { expression, reason: Unknown::Name })))
        };
        let (item, reading) = match value {
            Ok(expr) => (ProjectionItem { expr, alias }, Reading::Quotient),
            Err(unknown) => (unknown_item(ty, alias), Reading::Unknown(unknown)),
        };
        let source = ColumnSource { number, reading, constant: false };
        (item, ProjectionType { typmod: None, source })
    }

    fn site(&self, operands: Operands, rows: RelationalExpression) -> ZeroDivisorSite {
        let Operands { numerator, denominator, null_if } = operands;
        let mut items = Vec::with_capacity(3);
        let mut project = |expr, name: &str| {
            let alias = ColumnName::new(name);
            items.push(ProjectionItem { expr, alias: alias.clone() });
            alias
        };
        let numerator = project(numerator, "numerator");
        let denominator = project(denominator, "denominator");
        let null_if = null_if.map(|guard| project(guard, "null_if"));
        let rows = RelationalExpression::Project { input: Box::new(rows), items };
        let expression = self.expression.clone();
        ZeroDivisorSite { expression, rows, numerator, denominator, null_if }
    }
}

/// Where a division cannot be checked, because `PostgreSQL` may not evaluate it for every row.
#[derive(Clone, Copy, Debug)]
pub(super) struct Refusal {
    construct: &'static str,
    /// The rows here are not known either, so a quotient of a CTE cannot be read.
    columns: bool,
}

/// The divisions that one statement or CTE evaluates.
#[derive(Debug, Default)]
pub(super) struct Evaluated {
    /// Divisions whose rows are not known yet.
    open: Vec<Division>,
    sites: Vec<ZeroDivisorSite>,
}

struct Operand {
    value: ScalarExpression,
    ty: SqlType,
    number: NumberForm,
    /// `PostgreSQL` divides it as a numeric.
    numeric: bool,
}

/// An operand without a cast to `numeric`, which keeps every number.
#[derive(Clone, Copy)]
struct Widened<'e> {
    expr: &'e Expr,
    numeric: bool,
}

struct Terms {
    numerator: Operand,
    denominator: Operand,
    null_if: Option<Operand>,
    /// The numerator is the unfiltered count, which is not the one the query divides.
    partial: bool,
}

impl Terms {
    fn operands(&self) -> Operands {
        let guard = self.null_if.as_ref();
        Operands {
            numerator: self.numerator.value.clone(),
            denominator: self.denominator.value.clone(),
            null_if: guard.map(|guard| guard.value.clone()),
        }
    }

    // PostgreSQL: divides as numeric if either operand is numeric. NULLIF returns its first
    // argument as `=` reads it, so a numeric guard makes an integer divisor numeric.
    fn is_numeric(&self) -> bool {
        let guard = self.null_if.iter();
        [&self.numerator, &self.denominator].into_iter().chain(guard).any(|term| term.numeric)
    }

    fn quotient(&self) -> Result<Quotient, Unknown> {
        let number = self.numerator.number.widened(self.denominator.number);
        if self.partial {
            return Err(Unknown::PartialCount);
        }
        if self.is_numeric() {
            let scale = number.scale.ok_or(Unknown::Scale)?;
            return Ok(Quotient::Numeric { scale: scale.min(MAX_SCALE.unsigned_abs()) });
        }
        if number.widest == IntegerResult::Numeric {
            return Err(Unknown::IntegerWidth);
        }
        Ok(Quotient::Integer)
    }

    fn value(&self, op: BinaryOp) -> ScalarExpression {
        let Operands { mut numerator, denominator, null_if } = self.operands();
        let guard = self.null_if.iter();
        let mut terms = [&self.numerator, &self.denominator].into_iter().chain(guard);
        if matches!(op, BinaryOp::Div(Quotient::Numeric { .. }))
            && !terms.any(|term| term.ty == SqlType::Numeric)
        {
            let zero = ScalarExpression::Literal(Literal::Numeric(Numeric::from_i64(0)));
            numerator = ScalarExpression::binary(BinaryOp::Add, numerator, zero);
        }
        let divisor = match null_if {
            Some(guard) => ScalarExpression::binary(BinaryOp::NullIf, denominator, guard),
            None => denominator,
        };
        ScalarExpression::binary(op, numerator, divisor)
    }
}

pub(super) fn division_operator(expr: &Expr) -> Option<DivisionOp> {
    let Expr::BinaryOp { op, .. } = unwrap_nested(expr) else { return None };
    let Some(OperatorKind::Division(op)) = binary_operator(op) else { return None };
    Some(op)
}

impl Lowerer<'_> {
    pub(super) fn refusing<T>(&self, construct: &'static str, lower: impl FnOnce() -> T) -> T {
        let columns = self.refused.get().is_some_and(|refusal| refusal.columns);
        self.with_refusal(Refusal { construct, columns }, lower)
    }

    pub(super) fn refusing_quotients<T>(
        &self,
        construct: &'static str,
        lower: impl FnOnce() -> T,
    ) -> T {
        self.with_refusal(Refusal { construct, columns: true }, lower)
    }

    /// Refuses divisions in a nested query, whose own rows are known.
    pub(super) fn within<T>(&self, construct: &'static str, lower: impl FnOnce() -> T) -> T {
        self.with_refusal(Refusal { construct, columns: false }, lower)
    }

    fn with_refusal<T>(&self, refusal: Refusal, lower: impl FnOnce() -> T) -> T {
        let outer = self.refused.replace(Some(refusal));
        let result = lower();
        self.refused.set(outer);
        result
    }

    /// Lowers a CTE apart from the statement, which evaluates it only if it refers to it.
    pub(super) fn isolated(
        &self,
        lower: impl FnOnce(&Self) -> Result<integer::Projection>,
    ) -> Result<integer::CteDefinition> {
        let lowerer = Self { evaluated: Rc::default(), ..self.clone() };
        let projection = lower(&lowerer)?;
        Ok(integer::CteDefinition { projection, sites: lowerer.take_sites() })
    }

    pub(super) fn take_sites(&self) -> Vec<ZeroDivisorSite> {
        std::mem::take(&mut self.evaluated.borrow_mut().sites)
    }

    pub(super) fn evaluate(&self, sites: &[ZeroDivisorSite]) {
        let evaluated = &mut *self.evaluated.borrow_mut();
        for site in sites {
            if !evaluated.sites.contains(site) {
                evaluated.sites.push(site.clone());
            }
        }
    }

    pub(super) fn inspected_divisions(&self) -> usize {
        self.divisions.borrow().len()
    }

    pub(super) fn check_read(&self, column: &BoundColumn, span: Span) -> Result<()> {
        match &column.source.reading {
            Reading::Plain => Ok(()),
            Reading::Unknown(quotient) => Err(self.unknown_quotient(quotient, span)),
            Reading::Quotient => match self.refused.get() {
                Some(Refusal { construct, columns: true }) => {
                    let problem = format!("quotient column `{}` in {construct}", column.name);
                    Err(self.unsupported(problem, span))
                }
                Some(Refusal { columns: false, .. }) | None => Ok(()),
            },
        }
    }

    pub(super) fn unknown_quotient(&self, quotient: &UnknownQuotient, span: Span) -> FrontendError {
        let UnknownQuotient { expression, reason } = quotient;
        self.unsupported(unknown_value(expression, reason), span)
    }

    pub(super) fn quotient_form(&self, expr: &Expr) -> Option<NumberForm> {
        division_operator(expr)?;
        self.divisions.borrow().get(&expr.span()).map(|division| division.number)
    }

    pub(super) fn lower_division(
        &self,
        op: DivisionOp,
        [left, right]: [&Expr; 2],
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<Division> {
        if let Some(Refusal { construct, .. }) = self.refused.get() {
            return Err(self.unsupported(format!("`{op}` in {construct}"), span));
        }
        let expression = format!("{left} {op} {right}");
        let start = cx.aggs.as_deref().map_or(0, SelectAggregates::len);
        let terms = self.division_terms(&expression, [left, right], cx)?;
        let operands = terms.operands();
        let scope = cx.names.scope();
        if operands.each().all(|operand| scope.is_constant(operand))
            && operands.each().any(|operand| scope.reads_constant_column(operand))
        {
            return Err(self.unsupported("division of constants read through a CTE", span));
        }
        let numeric = terms.is_numeric();
        let value = match op {
            DivisionOp::Remainder if numeric => {
                return Err(self.unsupported("`%` with a numeric operand", span));
            }
            DivisionOp::Remainder if terms.partial => Err(Unknown::PartialCount),
            DivisionOp::Remainder => Ok(terms.value(BinaryOp::Rem)),
            DivisionOp::Quotient => terms.quotient().map(|kind| terms.value(BinaryOp::Div(kind))),
        };
        if value.is_err()
            && let Some(aggs) = &mut cx.aggs
        {
            aggs.keep_for_operands(start);
        }
        let unknown = |reason| Rc::new(UnknownQuotient { expression: expression.clone(), reason });
        let value = value.map_err(unknown);
        let (ty, number) = if numeric {
            (SqlType::Numeric, NumberForm::default())
        } else {
            (SqlType::Int, terms.numerator.number.widened(terms.denominator.number))
        };
        let division = Division { expression, operands, ty, number, value };
        self.divisions.borrow_mut().insert(span, division.clone());
        self.evaluated.borrow_mut().open.push(division.clone());
        Ok(division)
    }

    fn division_terms(
        &self,
        expression: &str,
        [left, right]: [&Expr; 2],
        cx: &mut ExprCx<'_>,
    ) -> Result<Terms> {
        let left = self.widened(left)?;
        let right = self.widened(right)?;
        let (divisor, guard) = self.divisor(right.expr)?;
        let divisor = self.widened(divisor)?;
        let guard = guard.map(|guard| self.widened(guard)).transpose()?;
        if bare_null(divisor.expr) && bare_null(guard.unwrap_or(left).expr) {
            return Err(self.unsupported("division with ambiguous NULL types", right.expr.span()));
        }
        let count = self.ratio_count(left, divisor, cx)?;
        let left = count.as_ref().map_or(left, |(all, numeric)| Widened {
            expr: all,
            numeric: left.numeric || *numeric,
        });
        let divisor = Widened { numeric: divisor.numeric || right.numeric, ..divisor };
        Ok(Terms {
            numerator: self.division_operand(left, expression, cx)?,
            denominator: self.division_operand(divisor, expression, cx)?,
            null_if: guard.map(|guard| self.division_operand(guard, expression, cx)).transpose()?,
            partial: count.is_some(),
        })
    }

    fn division_operand(
        &self,
        operand: Widened<'_>,
        expression: &str,
        cx: &mut ExprCx<'_>,
    ) -> Result<Operand> {
        let Widened { expr, numeric } = operand;
        if bare_null(expr) {
            let value = ScalarExpression::Literal(Literal::TypedNull(SqlType::Int));
            let number = NumberForm { scale: Some(0), ..NumberForm::default() };
            return Ok(Operand { value, ty: SqlType::Int, number, numeric });
        }
        let value = self.lower_expr(expr, cx)?;
        let grouped = self.grouped_scope(cx, expr.span())?;
        let scope: &OutputSchema = grouped.as_ref().unwrap_or(cx.scope);
        let ty = expression_type(scope, &value).map_err(|e| self.ir_error(e, expr.span()))?;
        let ty = ty.map_or(SqlType::Text, |ty| ty.sql);
        if !ty.is_numeric() {
            let expression = expression.to_owned();
            let source = LawError::OperandType { expression, actual: ty };
            return Err(FrontendError::Law { source, span: self.span(expr.span()) });
        }
        let ungrouped = SelectAggregates::default();
        let aggs = cx.aggs.as_deref().unwrap_or(&ungrouped);
        let number = self.projected_type(expr, &value, cx.names.scope(), aggs)?.source.number;
        let numeric = numeric || ty == SqlType::Numeric || number.integer == IntegerResult::Numeric;
        Ok(Operand { value, ty, number, numeric })
    }

    fn divisor<'e>(&self, expr: &'e Expr) -> Result<(&'e Expr, Option<&'e Expr>)> {
        let Expr::Function(func) = expr else { return Ok((expr, None)) };
        if !matches!(func.name.0.as_slice(), [ObjectNamePart::Identifier(name)]
            if name.quote_style.is_none() && name.value.eq_ignore_ascii_case("nullif"))
        {
            return Ok((expr, None));
        }
        self.reject_call_modifiers(func, "NULLIF FILTER clause")?;
        let [value, guard] = self.binary_arguments(func, "NULLIF")?;
        Ok((value, Some(guard)))
    }

    fn widened<'e>(&self, expr: &'e Expr) -> Result<Widened<'e>> {
        let expr = unwrap_nested(expr);
        let kept = Widened { expr, numeric: false };
        let Some(cast) = self.typed_constant(expr)? else { return Ok(kept) };
        let ConstantOperand::Expr(inner) = cast.operand else { return Ok(kept) };
        let target = CastTarget::from_data_type(cast.data_type)
            .map_err(|source| self.numeric_error(source, cast.span))?;
        let Some(CastTarget { ty: CastType::Numeric, typmod: None, .. }) = target else {
            return Ok(kept);
        };
        // PostgreSQL: widening a number to unconstrained numeric preserves zero, NULL and NaN.
        let inner = unwrap_nested(inner);
        if matches!(inner, Expr::Value(value) if !matches!(value.value, Value::Number(..))) {
            return Ok(kept);
        }
        Ok(Widened { expr: inner, numeric: true })
    }

    /// Finds the rows of the divisions in the SELECT list and the sort keys.
    pub(super) fn evaluate_selected(&self, input: &RelationalExpression, aggs: &SelectAggregates) {
        let evaluated = &mut *self.evaluated.borrow_mut();
        for division in std::mem::take(&mut evaluated.open) {
            let columns: Vec<_> = division.operands.each().flat_map(|o| o.columns()).collect();
            let rows = if aggs.is_aggregate() {
                aggs.operand_rows(input.clone(), &columns)
            } else {
                input.clone()
            };
            evaluated.sites.push(division.site(division.operands.clone(), rows));
        }
    }
}

pub(super) fn unknown_value(expression: &str, reason: impl fmt::Display) -> String {
    format!("reading `{expression}`, whose value sqlws does not know because {reason}")
}

fn bare_null(expr: &Expr) -> bool {
    matches!(unwrap_nested(expr), Expr::Value(ValueWithSpan { value: Value::Null, .. }))
}
