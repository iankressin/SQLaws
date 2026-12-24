use std::collections::BTreeSet;
use std::fmt;
use std::num::NonZeroUsize;

use serde::Serialize;
use sqlws_frontend::application::{ParameterSpec, ResolvedParameter};
use sqlws_ir::{CellValue, Literal, ReportOutcome, ReportViolation, SqlType};

use super::{CheckError, Query, Statement, UnmappedQuery};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[must_use]
pub struct Param {
    ty: Option<SqlType>,
    nullable: Option<bool>,
    fixed: Option<Literal>,
}

impl Param {
    pub const fn symbolic() -> Self {
        Self { ty: None, nullable: None, fixed: None }
    }

    pub fn fixed(value: impl Into<Literal>) -> Self {
        Self { fixed: Some(value.into()), ..Self::symbolic() }
    }

    pub const fn null() -> Self {
        Self { ty: None, nullable: None, fixed: Some(Literal::Null) }
    }

    pub const fn typed(mut self, ty: SqlType) -> Self {
        self.ty = Some(ty);
        self
    }

    pub const fn not_null(mut self) -> Self {
        self.nullable = Some(false);
        self
    }

    fn attach(&self, input: &mut ParameterSpec) -> Result<(), CheckError> {
        let position = input.position;
        if input.ty.zip(self.ty).is_some_and(|(a, b)| a != b)
            || input.nullable.zip(self.nullable).is_some_and(|(a, b)| a != b)
            || input.fixed.as_ref().zip(self.fixed.as_ref()).is_some_and(|(a, b)| a != b)
        {
            return Err(CheckError::ConflictingOverride(position));
        }
        input.ty = self.ty.or(input.ty);
        input.nullable = self.nullable.or(input.nullable);
        if let Some(value) = &self.fixed {
            input.fixed = Some(value.clone());
        }
        Ok(())
    }
}

pub trait ParameterKey<Q> {
    fn name(&self) -> &str;
}

impl<Q> ParameterKey<Q> for &str {
    fn name(&self) -> &str {
        self
    }
}

pub trait Override<Q> {
    fn into_entry(self) -> (Option<String>, Param);
}

impl<Q> Override<Q> for Param {
    fn into_entry(self) -> (Option<String>, Param) {
        (None, self)
    }
}

impl<Q, K: ParameterKey<Q>> Override<Q> for (K, Param) {
    fn into_entry(self) -> (Option<String>, Param) {
        (Some(self.0.name().to_owned()), self.1)
    }
}

#[derive(Debug)]
#[must_use]
pub struct WithParams<Q> {
    query: Q,
    entries: Vec<(Option<String>, Param)>,
}

pub fn with_params<Q>(
    query: Q,
    overrides: impl IntoIterator<Item = impl Override<Q>>,
) -> WithParams<Q> {
    WithParams { query, entries: overrides.into_iter().map(Override::into_entry).collect() }
}

impl<Q: Query> Query for WithParams<Q> {
    type Adapter = Q::Adapter;
    type Row = Q::Row;

    fn render(self) -> Result<Statement, CheckError> {
        self.query.render()?.attach(self.entries)
    }
}

impl<A, Q: UnmappedQuery<A>> UnmappedQuery<A> for WithParams<Q> {
    const POSITIONAL: bool = Q::POSITIONAL;

    fn render_unmapped(self) -> Result<Statement, CheckError> {
        self.query.render_unmapped()?.attach(self.entries)
    }
}

impl Statement {
    #[must_use]
    pub fn new(sql: impl Into<String>) -> Self {
        Self { sql: sql.into(), parameters: Vec::new() }
    }

    #[must_use]
    pub fn with_parameter_names(
        mut self,
        names: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.parameters = names
            .into_iter()
            .enumerate()
            .map(|(index, name)| ParameterSpec {
                position: NonZeroUsize::MIN.saturating_add(index),
                name: Some(name.into()),
                ty: None,
                nullable: None,
                fixed: None,
            })
            .collect();
        self
    }

    fn attach_named(
        &mut self,
        key: String,
        value: &Param,
        seen: &mut BTreeSet<String>,
    ) -> Result<(), CheckError> {
        if !seen.insert(key.clone()) {
            return Err(CheckError::DuplicateName(key));
        }
        let mut found = false;
        for input in self.parameters.iter_mut().filter(|p| p.name.as_ref() == Some(&key)) {
            value.attach(input)?;
            found = true;
        }
        if !found {
            return Err(CheckError::UnknownName(key));
        }
        Ok(())
    }

    fn attach(mut self, overrides: Vec<(Option<String>, Param)>) -> Result<Self, CheckError> {
        let mut seen = BTreeSet::new();
        for (index, (name, value)) in overrides.into_iter().enumerate() {
            if let Some(key) = name {
                self.attach_named(key, &value, &mut seen)?;
                continue;
            }
            let position = NonZeroUsize::MIN.saturating_add(index);
            if let Some(input) = self.parameters.iter_mut().find(|p| p.position == position) {
                value.attach(input)?;
            } else {
                self.parameters.push(ParameterSpec {
                    position,
                    name: None,
                    ty: value.ty,
                    nullable: value.nullable,
                    fixed: value.fixed,
                });
            }
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize)]
pub struct ParameterInfo {
    pub position: NonZeroUsize,
    pub name: Option<String>,
    pub shared_position: NonZeroUsize,
    pub ty: SqlType,
    pub nullable: bool,
    pub fixed: Option<CellValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parsed_from: Option<String>,
}

impl fmt::Display for ParameterInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${}", self.position)?;
        if let Some(name) = &self.name {
            write!(f, " ({name})")?;
        }
        if let Some(value) = &self.fixed {
            return write!(f, " = {}", crate::format_cell(value));
        }
        if self.position != self.shared_position {
            return write!(f, " = ${}", self.shared_position);
        }
        let nullability = if self.nullable { "nullable" } else { "not null" };
        write!(f, " = symbolic {} ({nullability})", self.ty)
    }
}

impl From<&ResolvedParameter> for ParameterInfo {
    fn from(input: &ResolvedParameter) -> Self {
        Self {
            position: input.position,
            name: input.name.clone(),
            shared_position: input.parameter.position,
            ty: input.parameter.ty,
            nullable: input.parameter.nullable,
            fixed: input.fixed.as_ref().map(CellValue::from),
            parsed_from: input.parsed_from.clone(),
        }
    }
}

pub(super) fn record_assignments(outcome: &mut ReportOutcome, inputs: &[ParameterInfo]) {
    let assignments = match outcome {
        ReportOutcome::Proven { .. }
        | ReportOutcome::Inconclusive { .. }
        | ReportOutcome::Violated(ReportViolation::Schema { .. }) => return,
        ReportOutcome::Violated(ReportViolation::Rows { counterexample, .. }) => {
            &mut counterexample.parameters
        }
        ReportOutcome::Violated(ReportViolation::Operands { data, .. }) => &mut data.parameters,
    };
    for input in inputs {
        let value = input.fixed.as_ref().or_else(|| assignments.get(&input.shared_position));
        if let Some(value) = value.cloned() {
            assignments.insert(input.position, value);
        }
    }
}
