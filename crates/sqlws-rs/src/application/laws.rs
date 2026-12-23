use std::marker::PhantomData;

use sqlws_frontend::application::{Call, Input, calls};
use sqlws_ir::ColumnName;

use super::keys::{Field, InputColumn, Mapping, SqlNames, SqlRow, Table, table_ref};

#[derive(Clone, Debug)]
pub struct Law<I = SqlNames, R = SqlRow> {
    pub(super) call: Call,
    pub(super) projection: Vec<Mapping>,
    types: PhantomData<fn(I, R)>,
}

impl<I, R> Law<I, R> {
    fn new(call: Call, projection: Vec<Mapping>) -> Self {
        Self { call, projection, types: PhantomData }
    }
}

impl Mapping {
    fn record(self, projection: &mut Vec<Self>) -> ColumnName {
        let column = ColumnName::new(&self.column);
        projection.push(self);
        column
    }
}

pub trait Fields<'a, R> {
    fn into_fields(self) -> Vec<Field<'a, R>>;
}

impl<'a, R> Fields<'a, R> for Field<'a, R> {
    fn into_fields(self) -> Vec<Field<'a, R>> {
        vec![self]
    }
}

impl<'a, R, const N: usize> Fields<'a, R> for [Field<'a, R>; N] {
    fn into_fields(self) -> Vec<Field<'a, R>> {
        self.into()
    }
}

impl<'a, R> Fields<'a, R> for Vec<Field<'a, R>> {
    fn into_fields(self) -> Self {
        self
    }
}

#[must_use]
pub fn unique<'a, I, R>(columns: impl Fields<'a, R>) -> Law<I, R> {
    unique_with(columns, false)
}

#[must_use]
pub fn unique_nulls_distinct<'a, I, R>(columns: impl Fields<'a, R>) -> Law<I, R> {
    unique_with(columns, true)
}

fn unique_with<'a, I, R>(columns: impl Fields<'a, R>, nulls_distinct: bool) -> Law<I, R> {
    let mut projection = Vec::new();
    let keys = columns
        .into_fields()
        .into_iter()
        .map(|field| field.mapping().record(&mut projection))
        .collect();
    Law::new(calls::unique(None, keys, nulls_distinct), projection)
}

#[must_use]
pub fn not_null<I, R>(column: Field<'_, R>) -> Law<I, R> {
    let mut projection = Vec::new();
    let name = column.mapping().record(&mut projection);
    Law::new(calls::not_null(None, name), projection)
}

#[must_use]
pub fn finite<I, R>(column: Field<'_, R>) -> Law<I, R> {
    let mut projection = Vec::new();
    let name = column.mapping().record(&mut projection);
    Law::new(calls::finite(None, name), projection)
}

#[must_use]
pub fn no_overlap<'a, I, R>(
    start: Field<'_, R>,
    end: Field<'_, R>,
    by: impl IntoIterator<Item = Field<'a, R>>,
) -> Law<I, R> {
    let mut projection = Vec::new();
    let mut project = |field: Field<'_, R>| field.mapping().record(&mut projection);
    let call = calls::no_overlap(
        None,
        project(start),
        project(end),
        by.into_iter().map(project).collect(),
    );
    Law::new(call, projection)
}

#[derive(Debug)]
#[must_use]
pub struct CountOptions<I, T, R> {
    output: Option<Mapping>,
    more_inputs: Vec<Input>,
    keys: Vec<(ColumnName, Mapping)>,
    filtered: bool,
    types: PhantomData<fn(I, T, R)>,
}

impl<I, T, R> Default for CountOptions<I, T, R> {
    fn default() -> Self {
        Self {
            output: None,
            more_inputs: Vec::new(),
            keys: Vec::new(),
            filtered: false,
            types: PhantomData,
        }
    }
}

impl<I, T: Table<I>, R> CountOptions<I, T, R> {
    pub fn output(mut self, column: Field<'_, R>) -> Self {
        self.output = Some(column.mapping());
        self
    }

    /// Adds the row count of `table` to the input side of a count law.
    pub fn plus_rows<U: Table<I>>(mut self, table: U) -> Self {
        self.more_inputs.push(Input { table: table_ref(table), column: None });
        self
    }

    /// Adds the sum of `column` in `table` to the input side of [`preserves_sum`].
    pub fn plus_sum<U: Table<I>>(mut self, table: U, column: impl InputColumn<I, U>) -> Self {
        self.more_inputs.push(Input { table: table_ref(table), column: Some(column.name()) });
        self
    }

    /// Compares totals per key. Every input needs a column with the name of `input`.
    pub fn by(mut self, input: impl InputColumn<I, T>, output: Field<'_, R>) -> Self {
        self.keys.push((input.name(), output.mapping()));
        self
    }

    pub const fn filtered(mut self) -> Self {
        self.filtered = true;
        self
    }

    fn comparison(self, input: T, projection: &mut Vec<Mapping>) -> calls::Comparison {
        let by =
            self.keys.into_iter().map(|(key, field)| (key, field.record(projection))).collect();
        calls::Comparison {
            input: table_ref(input),
            more_inputs: self.more_inputs,
            subject: None,
            by,
            filtered: self.filtered,
        }
    }

    fn count(
        mut self,
        input: T,
        bind: fn(calls::Comparison, Option<ColumnName>) -> Call,
    ) -> Law<I, R> {
        let mut projection = Vec::new();
        let output = self.output.take().map(|field| field.record(&mut projection));
        let call = bind(self.comparison(input, &mut projection), output);
        Law::new(call, projection)
    }
}

#[must_use]
pub fn preserves_count<I, T: Table<I>, R>(input: T, options: CountOptions<I, T, R>) -> Law<I, R> {
    options.count(input, calls::preserves_count)
}

#[must_use]
pub fn at_most_once<I, T: Table<I>, R>(input: T, options: CountOptions<I, T, R>) -> Law<I, R> {
    options.count(input, calls::at_most_once)
}

#[must_use]
pub fn at_least_once<I, T: Table<I>, R>(input: T, options: CountOptions<I, T, R>) -> Law<I, R> {
    options.count(input, calls::at_least_once)
}

#[must_use]
pub fn preserves_sum<I, T: Table<I>, R>(
    input: T,
    column: impl InputColumn<I, T>,
    output: Field<'_, R>,
    options: CountOptions<I, T, R>,
) -> Law<I, R> {
    let mut projection = Vec::new();
    let output = output.mapping().record(&mut projection);
    let comparison = options.comparison(input, &mut projection);
    Law::new(calls::preserves_sum(comparison, column.name(), output), projection)
}
