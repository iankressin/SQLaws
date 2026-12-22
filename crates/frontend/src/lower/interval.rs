use std::collections::BTreeSet;

use sqlparser::ast::{
    DataType, DateTimeField, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgOperator,
    Ident, Interval as IntervalLiteral, IntervalFields, Spanned, UnaryOperator, Value,
    ValueWithSpan,
};
use sqlparser::tokenizer::Span;

use super::cast::ConstantOperand;
use super::functions::TimeFunction;
use super::parse::{single_quoted, single_quoted_value};
use super::rewrite::unwrap_nested;
use super::{Lowerer, Result};
use crate::error::FrontendError;
use crate::temporal::{Interval, IntervalError, IntervalParts, TimeUnit};

const MAKE_INTERVAL_PARTS: [&str; 7] =
    ["years", "months", "weeks", "days", "hours", "mins", "secs"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum IntervalConstant {
    Null,
    Value(Interval),
}

impl Lowerer<'_> {
    /// The value of a constant of type `interval`, or `None` for an expression of another type.
    pub(super) fn interval_constant(&self, expr: &Expr) -> Result<Option<IntervalConstant>> {
        let expr = unwrap_nested(expr);
        if let Expr::Interval(literal) = expr {
            return self.interval_literal(literal, expr.span()).map(Some);
        }
        if let Expr::Function(func) = expr {
            if self.time_function(func) != Some(TimeFunction::MakeInterval) {
                return Ok(None);
            }
            return self.make_interval(func).map(Some);
        }
        let Some(constant) = self.typed_constant(expr)? else { return Ok(None) };
        let DataType::Interval { fields, precision } = constant.data_type else { return Ok(None) };
        let field = match (fields, precision) {
            (None, None) => None,
            (Some(fields), None) => Some(self.single_field(*fields, constant.span)?),
            (_, Some(_)) => {
                return Err(self.unsupported("INTERVAL with a precision", constant.span));
            }
        };
        let text = match constant.operand {
            ConstantOperand::Text(value) => {
                single_quoted_value(value).map(|text| (text, value.span))
            }
            ConstantOperand::Expr(operand) => {
                let operand = unwrap_nested(operand);
                if is_null(operand) {
                    return Ok(Some(IntervalConstant::Null));
                }
                single_quoted(operand)
            }
        };
        let Some((text, span)) = text else {
            return Err(self.unsupported("cast of a value to INTERVAL", constant.span));
        };
        self.parse_interval(text, field, span).map(Some)
    }

    pub(super) fn parse_interval(
        &self,
        text: &str,
        field: Option<TimeUnit>,
        span: Span,
    ) -> Result<IntervalConstant> {
        Interval::parse(text, field)
            .map(IntervalConstant::Value)
            .map_err(|source| self.interval_error(source, span))
    }

    pub(super) fn interval_error(&self, source: IntervalError, span: Span) -> FrontendError {
        self.temporal_error(source.into(), span)
    }

    fn interval_literal(&self, literal: &IntervalLiteral, span: Span) -> Result<IntervalConstant> {
        let IntervalLiteral {
            value,
            leading_field,
            leading_precision,
            last_field,
            fractional_seconds_precision,
        } = literal;
        if leading_precision.is_some() || fractional_seconds_precision.is_some() {
            return Err(self.unsupported("INTERVAL with a precision", span));
        }
        let Some((text, text_span)) = single_quoted(value) else {
            return Err(self.unsupported("INTERVAL without a string literal", span));
        };
        let field = match (leading_field, last_field) {
            (None, None) => None,
            (Some(DateTimeField::Year), None) => Some(TimeUnit::Year),
            (Some(DateTimeField::Month), None) => Some(TimeUnit::Month),
            (Some(DateTimeField::Day), None) => Some(TimeUnit::Day),
            (Some(DateTimeField::Hour), None) => Some(TimeUnit::Hour),
            (Some(DateTimeField::Minute), None) => Some(TimeUnit::Minute),
            (Some(DateTimeField::Second), None) => Some(TimeUnit::Second),
            (Some(field), None) => {
                return Err(self.unsupported(format!("INTERVAL with the field {field}"), span));
            }
            (_, Some(_)) => return Err(self.unsupported("INTERVAL with a field range", span)),
        };
        self.parse_interval(text, field, text_span)
    }

    fn single_field(&self, fields: IntervalFields, span: Span) -> Result<TimeUnit> {
        match fields {
            IntervalFields::Year => Ok(TimeUnit::Year),
            IntervalFields::Month => Ok(TimeUnit::Month),
            IntervalFields::Day => Ok(TimeUnit::Day),
            IntervalFields::Hour => Ok(TimeUnit::Hour),
            IntervalFields::Minute => Ok(TimeUnit::Minute),
            IntervalFields::Second => Ok(TimeUnit::Second),
            IntervalFields::YearToMonth
            | IntervalFields::DayToHour
            | IntervalFields::DayToMinute
            | IntervalFields::DayToSecond
            | IntervalFields::HourToMinute
            | IntervalFields::HourToSecond
            | IntervalFields::MinuteToSecond => {
                Err(self.unsupported("INTERVAL with a field range", span))
            }
        }
    }

    // PostgreSQL: make_interval is strict, so one NULL argument makes the interval NULL.
    fn make_interval(&self, func: &Function) -> Result<IntervalConstant> {
        let mut parts = IntervalParts::default();
        let mut given = BTreeSet::new();
        let mut has_null = false;
        for (position, argument) in self.call_arguments(func, "make_interval")?.iter().enumerate() {
            let (index, name, value) = self.interval_part(argument, position)?;
            if !given.insert(index) {
                return Err(self.unsupported("make_interval with a repeated argument", func.span()));
            }
            if is_null(value) {
                has_null = true;
                continue;
            }
            let number = signed_number(value).filter(|number| parts.set(index, number).is_some());
            if number.is_none() {
                let construct = format!("make_interval with `{name}` set to {value}");
                return Err(self.unsupported(construct, value.span()));
            }
        }
        if has_null {
            return Ok(IntervalConstant::Null);
        }
        Interval::from_parts(parts).map(IntervalConstant::Value).ok_or_else(|| {
            self.interval_error(IntervalError::OutOfRange { input: func.to_string() }, func.span())
        })
    }

    fn interval_part<'a>(
        &self,
        argument: &'a FunctionArg,
        position: usize,
    ) -> Result<(usize, &'static str, &'a Expr)> {
        use FunctionArgOperator::{Assignment, RightArrow};
        let named = |label: &Ident| {
            let label = self.dialect.normalize(label);
            MAKE_INTERVAL_PARTS.iter().position(|part| *part == label)
        };
        let found = match argument {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(value)) => Some((Some(position), value)),
            FunctionArg::ExprNamed {
                name: Expr::Identifier(label),
                arg: FunctionArgExpr::Expr(value),
                operator: RightArrow | Assignment,
            } => Some((named(label), value)),
            FunctionArg::Unnamed(_) | FunctionArg::Named { .. } | FunctionArg::ExprNamed { .. } => {
                None
            }
        };
        found
            .and_then(|(index, value)| Some((index?, *MAKE_INTERVAL_PARTS.get(index?)?, value)))
            .ok_or_else(|| {
                let construct = format!("make_interval with the argument `{argument}`");
                self.unsupported(construct, argument.span())
            })
    }
}

pub(super) fn is_null(expr: &Expr) -> bool {
    matches!(expr, Expr::Value(ValueWithSpan { value: Value::Null, .. }))
}

fn signed_number(expr: &Expr) -> Option<String> {
    let mut expr = unwrap_nested(expr);
    let mut is_negative = false;
    while let Expr::UnaryOp { op: UnaryOperator::Minus, expr: inner } = expr {
        is_negative = !is_negative;
        expr = unwrap_nested(inner);
    }
    let Expr::Value(ValueWithSpan { value: Value::Number(raw, false), .. }) = expr else {
        return None;
    };
    Some(format!("{}{}", if is_negative { "-" } else { "" }, raw.replace('_', "")))
}
