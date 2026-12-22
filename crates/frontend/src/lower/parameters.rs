use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::num::NonZeroUsize;

use sqlparser::ast::{Expr, Value, ValueWithSpan};
use sqlparser::tokenizer::Span;
use sqlws_ir::{Literal, Numeric, NumericTypmod, Parameter, ScalarExpression, SqlType};

use super::analyze::wider_type;
use super::rewrite::unwrap_nested;
use super::temporal::{TemporalType, TemporalValue};
use super::{Lowerer, Result, unsupported_at};
use crate::error::FrontendError;
use crate::schema::SchemaSpec;

#[doc = "What an application states about the parameter at one `$n` position. Positions with the same name are one input: they share its type, nullability and value."]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParameterSpec {
    pub position: NonZeroUsize,
    pub name: Option<String>,
    #[doc = "The type inferred from the query when absent."]
    pub ty: Option<SqlType>,
    #[doc = "`true` when absent."]
    pub nullable: Option<bool>,
    #[doc = "Every value of the type when absent."]
    pub fixed: Option<Literal>,
}

#[doc = "A parameter position of a lowered query. `parameter` carries the first position of its input, so positions that share an input have equal parameters."]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedParameter {
    pub position: NonZeroUsize,
    pub name: Option<String>,
    pub parameter: Parameter,
    #[doc = "The fixed value as a literal of the parameter's type."]
    pub fixed: Option<Literal>,
    pub parsed_from: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ParameterUse {
    position: NonZeroUsize,
    span: Span,
}

#[derive(Debug, Default)]
pub(crate) struct Parameters {
    accepted: bool,
    first_positions: BTreeMap<NonZeroUsize, NonZeroUsize>,
    inputs: BTreeMap<NonZeroUsize, ParameterSpec>,
    inferred: RefCell<BTreeMap<NonZeroUsize, SqlType>>,
    deferred_null_tests: RefCell<Vec<ParameterUse>>,
    resolved: RefCell<BTreeMap<NonZeroUsize, ResolvedParameter>>,
}

impl ParameterSpec {
    const fn symbolic(position: NonZeroUsize) -> Self {
        Self { position, name: None, ty: None, nullable: None, fixed: None }
    }

    fn label(&self, position: NonZeroUsize) -> String {
        self.name
            .as_ref()
            .map_or_else(|| format!("${position}"), |n| format!("${position} (`{n}`)"))
    }

    fn merge(&mut self, other: &Self) -> Result<()> {
        let fields = [
            ("types", merge_field(&mut self.ty, other.ty.as_ref())),
            ("nullability", merge_field(&mut self.nullable, other.nullable.as_ref())),
            ("fixed values", merge_field(&mut self.fixed, other.fixed.as_ref())),
        ];
        let Some((field, _)) = fields.into_iter().find(|(_, agrees)| !agrees) else {
            return Ok(());
        };
        let [first, second] = [self.position, other.position];
        let label = other.label(second);
        Err(unsupported_at(
            format!("conflicting {field} for parameters ${first} and {label}, which are one input"),
            None,
        ))
    }

    fn reject_fixed_null(&self) -> Result<()> {
        if self.nullable == Some(false) && self.fixed.as_ref().is_some_and(Literal::is_null) {
            let label = self.label(self.position);
            let construct = format!("fixed NULL for parameter {label} declared as not nullable");
            return Err(unsupported_at(construct, None));
        }
        Ok(())
    }
}

fn merge_field<T: Clone + Eq>(shared: &mut Option<T>, other: Option<&T>) -> bool {
    let Some(other) = other else { return true };
    shared.get_or_insert_with(|| other.clone()) == other
}

impl Parameters {
    pub(crate) fn declare(specs: &[ParameterSpec]) -> Result<Self> {
        let mut declared = BTreeMap::new();
        for spec in specs {
            if declared.insert(spec.position, spec).is_some() {
                let construct = format!("parameter ${} declared more than once", spec.position);
                return Err(unsupported_at(construct, None));
            }
        }
        let mut named = BTreeMap::new();
        let mut parameters = Self { accepted: true, ..Self::default() };
        for (position, spec) in declared {
            let first = match &spec.name {
                Some(name) => *named.entry(name).or_insert(position),
                None => position,
            };
            parameters.first_positions.insert(position, first);
            match parameters.inputs.entry(first) {
                Entry::Vacant(entry) => {
                    entry.insert(spec.clone());
                }
                Entry::Occupied(mut entry) => entry.get_mut().merge(spec)?,
            }
        }
        parameters.inputs.values().try_for_each(ParameterSpec::reject_fixed_null)?;
        Ok(parameters)
    }

    pub(crate) fn resolve<T>(
        self,
        sql: &str,
        schema: &SchemaSpec,
        lower: impl Fn(&Self) -> Result<T>,
    ) -> Result<(T, Vec<ResolvedParameter>)> {
        let mut lowered = lower(&self)?;
        if Lowerer::from_schema(sql, schema, &self).needs_second_pass()? {
            lowered = lower(&self)?;
        }
        Ok((lowered, self.into_resolved()?))
    }

    fn input(&self, position: NonZeroUsize) -> ParameterSpec {
        let first = self.first_positions.get(&position);
        let input = first.and_then(|first| self.inputs.get(first));
        input.cloned().unwrap_or_else(|| ParameterSpec::symbolic(position))
    }

    pub(super) fn any_fixed(&self) -> bool {
        self.inputs.values().any(|input| input.fixed.is_some())
    }

    fn into_resolved(self) -> Result<Vec<ResolvedParameter>> {
        let resolved = self.resolved.into_inner();
        for (position, first) in &self.first_positions {
            if !resolved.contains_key(position) {
                let label = self.inputs.get(first).map(|input| input.label(*position));
                let label = label.unwrap_or_else(|| format!("${position}"));
                let construct = format!("parameter {label} declared but absent from the SQL");
                return Err(unsupported_at(construct, None));
            }
        }
        Ok(resolved.into_values().collect())
    }
}

impl Lowerer<'_> {
    pub(super) fn parameter_use(&self, expr: &Expr) -> Result<Option<ParameterUse>> {
        let Expr::Value(ValueWithSpan { value: Value::Placeholder(text), span }) =
            unwrap_nested(expr)
        else {
            return Ok(None);
        };
        if !self.parameters.accepted {
            return Ok(None);
        }
        let position = text.strip_prefix('$').and_then(|digits| digits.parse().ok());
        let Some(position) = position else {
            let construct = format!("placeholder `{text}` (number parameters as $1, $2, ...)");
            return Err(self.unsupported(construct, *span));
        };
        Ok(Some(ParameterUse { position, span: *span }))
    }

    pub(super) fn expect_type(&self, expr: &Expr, expected: SqlType) -> Result<()> {
        if let Some(parameter) = self.parameter_use(expr)? {
            self.parameter_type(parameter, Some(expected))?;
        }
        Ok(())
    }

    pub(super) fn known_parameter_type(&self, parameter: ParameterUse) -> Option<SqlType> {
        let input = self.parameters.input(parameter.position);
        input.ty.or_else(|| self.parameters.inferred.borrow().get(&input.position).copied())
    }

    pub(super) fn parameter_modifier(
        &self,
        parameter: ParameterUse,
    ) -> Result<Option<NumericTypmod>> {
        let resolved = self.parameters.resolved.borrow();
        let Some(input) = resolved.get(&parameter.position) else { return Ok(None) };
        let Some(Literal::Numeric(value)) = &input.fixed else { return Ok(None) };
        let raw = input.parsed_from.clone().unwrap_or_else(|| value.to_string());
        self.dialect
            .decimal_modifier(&raw)
            .map_err(|source| self.numeric_error(source, parameter.span))
    }

    pub(super) fn parameter_value(
        &self,
        parameter: ParameterUse,
        expected: Option<SqlType>,
    ) -> Result<ScalarExpression> {
        let ty = self.parameter_type(parameter, expected)?;
        let input = self.parameters.input(parameter.position);
        let fixed = input.fixed.as_ref().map(|value| self.fixed_value(parameter, value, ty));
        let fixed = fixed.transpose()?;
        self.validate_parameter(parameter, ty, fixed.as_ref())?;
        if ty == SqlType::Opaque && fixed.is_none() {
            let problem = "of an opaque type, such as uuid, without a fixed value";
            return Err(self.unsupported_parameter(parameter, problem));
        }
        let symbolic =
            Parameter { position: input.position, ty, nullable: input.nullable.unwrap_or(true) };
        let parsed_from = input.fixed.and_then(|value| {
            let Literal::Text(text) = value else { return None };
            (ty != SqlType::Text).then_some(text)
        });
        let resolved = ResolvedParameter {
            position: parameter.position,
            name: input.name,
            parameter: symbolic,
            fixed: fixed.clone(),
            parsed_from,
        };
        self.parameters.resolved.borrow_mut().insert(parameter.position, resolved);
        Ok(fixed.map_or(ScalarExpression::Parameter(symbolic), ScalarExpression::Literal))
    }

    fn validate_parameter(
        &self,
        parameter: ParameterUse,
        ty: SqlType,
        fixed: Option<&Literal>,
    ) -> Result<()> {
        if !self.dialect.accepts_type(ty) {
            return Err(self.unsupported_parameter(parameter, &format!("of unsupported type {ty}")));
        }
        if let Some(Literal::Int(value)) = fixed
            && !self.dialect.integer_fits(*value)
        {
            return Err(self.unsupported_parameter(parameter, "outside the integer domain"));
        }
        if ty == SqlType::Numeric && self.dialect.max_decimal_precision().is_some() {
            let Some(value) = fixed else {
                return Err(self.unsupported_parameter(
                    parameter,
                    "without a fixed decimal precision and scale",
                ));
            };
            if !value.is_null()
                && !matches!(value, Literal::Numeric(n) if self.dialect.accepts_fixed_decimal(n))
            {
                return Err(
                    self.unsupported_parameter(parameter, "outside the finite decimal domain")
                );
            }
        }
        Ok(())
    }

    // PostgreSQL: a later use can supply the type of a parameter tested with IS NULL.
    pub(super) fn defer_untyped_null_test(&self, operand: &Expr) -> Result<bool> {
        let Some(parameter) = self.parameter_use(operand)? else { return Ok(false) };
        if self.known_parameter_type(parameter).is_some() {
            return Ok(false);
        }
        self.parameters.deferred_null_tests.borrow_mut().push(parameter);
        Ok(true)
    }

    fn needs_second_pass(&self) -> Result<bool> {
        let tests = self.parameters.deferred_null_tests.take();
        tests.iter().try_for_each(|test| self.parameter_type(*test, None).map(drop))?;
        Ok(!tests.is_empty())
    }

    pub(super) fn unsupported_parameter(
        &self,
        parameter: ParameterUse,
        problem: &str,
    ) -> FrontendError {
        let label = self.parameters.input(parameter.position).label(parameter.position);
        self.unsupported(format!("parameter {label} {problem}"), parameter.span)
    }

    // PostgreSQL: all uses of an undeclared parameter must agree on its inferred type.
    fn parameter_type(
        &self,
        parameter: ParameterUse,
        expected: Option<SqlType>,
    ) -> Result<SqlType> {
        let input = self.parameters.input(parameter.position);
        let problem = match (input.ty, self.known_parameter_type(parameter), expected) {
            (Some(declared), _, Some(expected))
                if wider_type(self.dialect, declared, expected).is_none() =>
            {
                format!("declared as {declared} where {expected} is expected")
            }
            (None, Some(known), Some(expected)) if known != expected => {
                format!("used both as {known} and as {expected} (declare its type)")
            }
            (Some(known), _, _) | (None, Some(known), _) => return Ok(known),
            (None, None, Some(expected)) => {
                self.parameters.inferred.borrow_mut().insert(input.position, expected);
                return Ok(expected);
            }
            (None, None, None) => "has no type the query determines (declare its type)".to_owned(),
        };
        Err(self.unsupported_parameter(parameter, &problem))
    }

    fn fixed_value(
        &self,
        parameter: ParameterUse,
        value: &Literal,
        ty: SqlType,
    ) -> Result<Literal> {
        let source = value.sql_type();
        if source.is_none() {
            return Ok(Literal::TypedNull(ty));
        }
        if source == Some(ty) {
            return Ok(value.clone());
        }
        let temporal = TemporalType::from_sql_type(ty);
        if let (Literal::Text(text), Some(temporal)) = (value, temporal) {
            return self.parse_temporal(temporal, text, parameter.span).map(TemporalValue::literal);
        }
        if let (Literal::Text(text), SqlType::Numeric) = (value, ty) {
            return self.parse_numeric_text(text, parameter.span).map(Literal::Numeric);
        }
        if let (Literal::Int(integer), SqlType::Numeric) = (value, ty) {
            return Ok(Literal::Numeric(Numeric::from_i64(*integer)));
        }
        let source = source.map_or_else(String::new, |source| format!(" {source}"));
        let problem = format!("of type {ty} with a fixed{source} value");
        Err(self.unsupported_parameter(parameter, &problem))
    }
}
