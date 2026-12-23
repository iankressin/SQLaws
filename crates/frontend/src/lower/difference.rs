use sqlparser::ast::{Expr, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::{BinaryOp, Literal, OutputSchema, ScalarExpression, SqlType, TimeField};

use super::analyze::sql_type;
use super::compare::Operand;
use super::interval::IntervalConstant;
use super::operators::ComparisonOp;
use super::temporal::TemporalType;
use super::{Lowerer, Result};
use crate::dialects::Extension;
use crate::error::FrontendError;
use crate::temporal::IntervalError;

const DIFFERENCE: &str = "difference of two timestamps";

/// An interval in a comparison: the number of seconds it counts as there.
#[derive(Clone, Debug)]
pub(super) struct ComparedInterval {
    seconds: ScalarExpression,
    construct: &'static str,
    span: Span,
}

impl Lowerer<'_> {
    pub(super) fn compared_interval(&self, expr: &Expr) -> Result<Option<Operand>> {
        if !self.dialect.supports(Extension::Intervals) {
            return Ok(None);
        }
        let Some(constant) = self.interval_constant(expr)? else { return Ok(None) };
        let span = expr.span();
        let seconds = self.interval_seconds(constant, span)?;
        let construct = "INTERVAL outside date/time arithmetic";
        Ok(Some(Operand::Interval(ComparedInterval { seconds, construct, span })))
    }

    pub(super) fn misplaced_interval(&self, interval: &ComparedInterval) -> FrontendError {
        self.unsupported(interval.construct, interval.span)
    }

    pub(super) fn compare_intervals(
        &self,
        op: ComparisonOp,
        interval: ComparedInterval,
        other: Operand,
        span: Span,
    ) -> Result<ScalarExpression> {
        let other = match other {
            Operand::Interval(other) => other.seconds,
            Operand::Untyped { text, span } => {
                self.interval_seconds(self.parse_interval(&text, None, span)?, span)?
            }
            Operand::Typed { expr: ScalarExpression::Literal(Literal::Null), .. } => null_seconds(),
            Operand::Typed { .. } | Operand::Parameter(_) | Operand::Computed(_) => {
                let construct = "INTERVAL compared with a value that is not a constant INTERVAL";
                return Err(self.unsupported(construct, span));
            }
        };
        Ok(op.apply(interval.seconds, other))
    }

    fn interval_seconds(&self, constant: IntervalConstant, span: Span) -> Result<ScalarExpression> {
        let IntervalConstant::Value(interval) = constant else { return Ok(null_seconds()) };
        let seconds = interval.compared_seconds().ok_or_else(|| {
            self.interval_error(IntervalError::OutOfRange { input: format!("{interval:?}") }, span)
        })?;
        Ok(ScalarExpression::Literal(Literal::Numeric(seconds)))
    }

    /// Lowers `left - right` when both are dates or timestamps.
    // PostgreSQL: gives an operand of unknown type the type of the other one.
    pub(super) fn difference(
        &self,
        [left, right]: [&Operand; 2],
        scope: &OutputSchema,
        span: Span,
    ) -> Result<Option<Operand>> {
        let types = [left, right].map(|operand| self.operand_type(operand, scope, sql_type));
        let [left_type, right_type] = types;
        let [left_type, right_type] = [left_type.or(right_type), right_type.or(left_type)]
            .map(|ty| ty.and_then(TemporalType::from_sql_type));
        let Some((left_type, right_type)) = left_type.zip(right_type) else { return Ok(None) };
        let ty = left_type.max(right_type);
        if ty == TemporalType::Date {
            return Err(self.unsupported("difference of two dates", span));
        }
        let epoch = |operand: &Operand, source: TemporalType| {
            let moment = self.operand_moment(operand.clone(), source, DIFFERENCE, span)?;
            let moment = self.converted(moment, ty, span)?;
            self.extracted(TimeField::Epoch, moment, DIFFERENCE, span)
        };
        let seconds = ScalarExpression::binary(
            BinaryOp::Sub,
            epoch(left, left_type)?,
            epoch(right, right_type)?,
        );
        let construct = "difference of two timestamps outside a comparison with an INTERVAL";
        Ok(Some(Operand::Interval(ComparedInterval { seconds, construct, span })))
    }
}

fn null_seconds() -> ScalarExpression {
    ScalarExpression::Literal(Literal::TypedNull(SqlType::Numeric))
}
