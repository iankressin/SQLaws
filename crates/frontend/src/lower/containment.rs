use sqlparser::ast::{
    Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList, FunctionArguments, Spanned,
    Value, ValueWithSpan,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{Literal, ScalarExpression, SqlType};

use super::analyze::operator_type;
use super::cast::{ConstantOperand, TypedConstant, range_type_of};
use super::expr::ExprCx;
use super::functions::range_type_named;
use super::parse::{single_quoted, single_quoted_value};
use super::range::{
    BoundFlags, ConstRange, RangeBound, RangeBuildError, RangeError, RangeText, RangeType,
    containment, make_range, parse_range_text,
};
use super::rewrite::unwrap_nested;
use super::temporal::{TemporalType, TemporalValue};
use super::{Lowerer, Result};
use crate::error::FrontendError;
use crate::span::TextSpan;

#[derive(Clone, Copy, Debug)]
enum RangeSource<'e> {
    Constructor(&'e Function),
    Literal(TypedConstant<'e>),
}

impl Lowerer<'_> {
    pub(super) fn lower_containment(
        &self,
        element: &Expr,
        range: &Expr,
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let Some((range_type, source)) = self.range_source(range)? else {
            let construct = "`<@`/`@>` without a constant daterange, tsrange or tstzrange";
            return Err(self.unsupported_or(construct, range.span(), span));
        };
        if self.range_source(element)?.is_some() {
            return Err(self.unsupported("range-to-range containment", span));
        }
        let element = self.lower_range_element(element, range_type, cx)?;
        let range = match source {
            RangeSource::Constructor(func) => self.constructed_range(range_type, func, cx)?,
            RangeSource::Literal(constant) => self.literal_range(range_type, constant)?,
        };
        Ok(containment(element, range, range_type.temporal_subtype()))
    }

    fn range_source<'e>(&self, expr: &'e Expr) -> Result<Option<(RangeType, RangeSource<'e>)>> {
        let expr = unwrap_nested(expr);
        if let Expr::Function(func) = expr
            && let Some(range_type) = range_type_named(&func.name)
        {
            return Ok(Some((range_type, RangeSource::Constructor(func))));
        }
        let Some(constant) = self.typed_constant(expr)? else {
            return Ok(None);
        };
        Ok(range_type_of(constant.data_type).map(|ty| (ty, RangeSource::Literal(constant))))
    }

    fn lower_range_element(
        &self,
        element: &Expr,
        range_type: RangeType,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        // PostgreSQL resolves an unknown-typed literal beside a range as a range (range <@ range),
        // never as an element, so it fails unless it is a valid range literal.
        if let Some((text, span)) = single_quoted(unwrap_nested(element)) {
            self.range_from_text(range_type, text, span)?;
            return Err(self.unsupported("range-to-range containment", span));
        }
        let lowered = self.lower_expr(element, cx)?;
        match operator_type(cx.scope, &lowered) {
            Some(actual) if actual != range_type.subtype() => {
                let source = RangeError::ElementType { range: range_type, element: actual };
                Err(self.range_error(source, element.span()))
            }
            Some(_) | None => Ok(lowered),
        }
    }

    fn literal_range(
        &self,
        range_type: RangeType,
        constant: TypedConstant<'_>,
    ) -> Result<ConstRange> {
        let text = match constant.operand {
            ConstantOperand::Text(value) => {
                single_quoted_value(value).map(|text| (text, value.span))
            }
            ConstantOperand::Expr(operand) => single_quoted(unwrap_nested(operand)),
        };
        let Some((text, span)) = text else {
            let construct = format!("{range_type} value that is not a string literal");
            return Err(self.unsupported(construct, constant.span));
        };
        self.range_from_text(range_type, text, span)
    }

    // PostgreSQL's range_in: parse the range syntax, then read each bound with the subtype's input
    // function under the session settings.
    fn range_from_text(&self, range_type: RangeType, text: &str, span: Span) -> Result<ConstRange> {
        let parsed = parse_range_text(text).map_err(|detail| {
            self.range_error(RangeError::Malformed { input: text.to_owned(), detail }, span)
        })?;
        let RangeText::Bounds { lower, upper, flags } = parsed else {
            return Ok(ConstRange::Empty);
        };
        let bound = |text: Option<String>, inclusive: bool| {
            text.map(|text| {
                let value = self.parse_temporal(range_type.temporal_subtype(), &text, span)?;
                Ok(RangeBound { value, inclusive })
            })
            .transpose()
        };
        let lower = bound(lower, flags.lower_inclusive)?;
        let upper = bound(upper, flags.upper_inclusive)?;
        build_range(range_type, [lower, upper], self.span(span))
    }

    fn constructed_range(
        &self,
        range_type: RangeType,
        func: &Function,
        cx: &mut ExprCx<'_>,
    ) -> Result<ConstRange> {
        let span = self.call_span(func);
        let (lower, upper, flags) = match self.range_constructor_args(func)?.as_slice() {
            [lower, upper] => (*lower, *upper, None),
            [lower, upper, flags] => (*lower, *upper, Some(*flags)),
            args => {
                let construct = format!("{range_type} constructor with {} arguments", args.len());
                return Err(FrontendError::UnsupportedConstruct { construct, span });
            }
        };
        let lower = self.range_bound_arg(lower, range_type, cx)?;
        let upper = self.range_bound_arg(upper, range_type, cx)?;
        let flags = flags.map(|flags| self.range_flags(flags, cx)).transpose()?;
        let flags = flags.unwrap_or(BoundFlags::DEFAULT);
        let lower = lower.map(|value| RangeBound { value, inclusive: flags.lower_inclusive });
        let upper = upper.map(|value| RangeBound { value, inclusive: flags.upper_inclusive });
        build_range(range_type, [lower, upper], span)
    }

    // A NULL constructor bound leaves that side unbounded; a bound of a narrower temporal type is
    // implicitly cast to the range subtype, as PostgreSQL resolves the constructor call. A typed
    // NULL bound must have such a type too, since PostgreSQL resolves the call before evaluating.
    fn range_bound_arg(
        &self,
        arg: &Expr,
        range_type: RangeType,
        cx: &mut ExprCx<'_>,
    ) -> Result<Option<TemporalValue>> {
        let arg = unwrap_nested(arg);
        let subtype = range_type.temporal_subtype();
        if let Some((text, span)) = single_quoted(arg) {
            return self.parse_temporal(subtype, text, span).map(Some);
        }
        let non_constant = || self.unsupported("non-constant range bound", arg.span());
        if self.column_ref(arg)?.is_some() {
            return Err(non_constant());
        }
        let ScalarExpression::Literal(literal) = self.lower_expr(arg, cx)? else {
            return Err(non_constant());
        };
        let value = TemporalValue::from_literal(&literal)
            .filter(|value| value.ty().implicitly_casts_to(subtype));
        if let Some(value) = value {
            return value
                .cast(subtype, self.session)
                .map(Some)
                .map_err(|err| self.temporal_error(err, arg.span()));
        }
        let Some(bound) = literal.sql_type() else {
            return Ok(None);
        };
        let is_fitting_null = literal.is_null()
            && TemporalType::from_sql_type(bound).is_some_and(|ty| ty.implicitly_casts_to(subtype));
        if is_fitting_null {
            return Ok(None);
        }
        Err(self.range_error(RangeError::BoundType { range: range_type, bound }, arg.span()))
    }

    fn range_flags(&self, arg: &Expr, cx: &mut ExprCx<'_>) -> Result<BoundFlags> {
        let arg = unwrap_nested(arg);
        if let Some((text, span)) = single_quoted(arg) {
            return BoundFlags::parse(text).map_err(|source| self.range_error(source, span));
        }
        if self.is_null_text(arg, cx)? {
            return Err(self.range_error(RangeError::NullBoundFlags, arg.span()));
        }
        Err(self.unsupported("range bound flags that are not a string literal", arg.span()))
    }

    // PostgreSQL resolves the flags argument as text, so an untyped NULL or a NULL cast to a text
    // type is a NULL flags argument.
    fn is_null_text(&self, arg: &Expr, cx: &mut ExprCx<'_>) -> Result<bool> {
        if let Expr::Value(ValueWithSpan { value: Value::Null, .. }) = arg {
            return Ok(true);
        }
        if self.typed_constant(arg)?.is_none() {
            return Ok(false);
        }
        let null_text = ScalarExpression::Literal(Literal::TypedNull(SqlType::Text));
        Ok(self.lower_expr(arg, cx)? == null_text)
    }

    fn range_constructor_args<'f>(&self, func: &'f Function) -> Result<Vec<&'f Expr>> {
        let span = func.span();
        self.reject_call_modifiers(func, "FILTER clause")?;
        let FunctionArguments::List(FunctionArgumentList { duplicate_treatment, args, clauses }) =
            &func.args
        else {
            return Err(self.unsupported("range constructor without an argument list", span));
        };
        let modifiers = [
            (duplicate_treatment.is_some().then_some(span), "DISTINCT/ALL in a range constructor"),
            ((!clauses.is_empty()).then_some(span), "clause inside a range constructor"),
        ];
        self.reject_clauses(span, modifiers)?;
        args.iter().map(|arg| self.positional_arg(arg)).collect()
    }

    fn positional_arg<'f>(&self, arg: &'f FunctionArg) -> Result<&'f Expr> {
        match arg {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(expr)) => Ok(expr),
            FunctionArg::Unnamed(
                FunctionArgExpr::QualifiedWildcard(_)
                | FunctionArgExpr::Wildcard
                | FunctionArgExpr::WildcardWithOptions(_),
            )
            | FunctionArg::Named { .. }
            | FunctionArg::ExprNamed { .. } => {
                Err(self.unsupported("named or wildcard range constructor argument", arg.span()))
            }
        }
    }
}

fn build_range(
    range_type: RangeType,
    [lower, upper]: [Option<RangeBound>; 2],
    span: Option<TextSpan>,
) -> Result<ConstRange> {
    make_range(range_type, lower, upper).map_err(|err| match err {
        RangeBuildError::Range(source) => FrontendError::InvalidRange { source, span },
        RangeBuildError::Temporal(source) => FrontendError::InvalidTemporalLiteral { source, span },
    })
}
