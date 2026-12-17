use std::marker::PhantomData;

use sqlws_frontend::application::{Call, Value};
use sqlws_ir::{ColumnName, LawName};

use super::keys::{Field, InputColumn, Mapping, SqlNames, SqlRow, Table, with_table};

#[derive(Clone, Debug)]
pub struct Law<I = SqlNames, R = SqlRow> {
    pub(super) call: Call,
    pub(super) projection: Vec<Mapping>,
    types: PhantomData<fn(I, R)>,
}

impl<I, R> Law<I, R> {
    fn new(name: &str) -> Self {
        Self { call: Call::new(LawName::new(name)), projection: Vec::new(), types: PhantomData }
    }

    fn record(&mut self, field: Field<'_, R>) -> ColumnName {
        let mapping = field.mapping();
        let column = ColumnName::new(&mapping.column);
        self.projection.push(mapping);
        column
    }

    fn field(mut self, name: &str, field: Field<'_, R>) -> Self {
        let column = self.record(field);
        self.call = self.call.with(name, Value::Column(column));
        self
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
    let mut law = Law::new("unique");
    let columns = columns.into_fields().into_iter().map(|field| law.record(field)).collect();
    law.call = law.call.with("columns", Value::Columns(columns));
    law
}

#[must_use]
pub fn unique_nulls_distinct<'a, I, R>(columns: impl Fields<'a, R>) -> Law<I, R> {
    let mut law = unique(columns);
    law.call = law.call.with("nulls_distinct", Value::Flag(true));
    law
}

#[must_use]
pub fn not_null<I, R>(column: Field<'_, R>) -> Law<I, R> {
    Law::new("not_null").field("column", column)
}

#[must_use]
pub fn finite<I, R>(column: Field<'_, R>) -> Law<I, R> {
    Law::new("finite").field("column", column)
}

#[must_use]
pub fn no_overlap<'a, I, R>(
    start: Field<'_, R>,
    end: Field<'_, R>,
    by: impl IntoIterator<Item = Field<'a, R>>,
) -> Law<I, R> {
    let mut law = Law::new("no_overlap").field("start", start).field("end", end);
    let columns = by.into_iter().map(|field| law.record(field)).collect();
    law.call = law.call.with("by", Value::Columns(columns));
    law
}

#[derive(Debug)]
#[must_use]
pub struct CountOptions<I, T, R> {
    output: Option<Mapping>,
    keys: Vec<(ColumnName, Mapping)>,
    filtered: bool,
    types: PhantomData<fn(I, T, R)>,
}

impl<I, T, R> Default for CountOptions<I, T, R> {
    fn default() -> Self {
        Self { output: None, keys: Vec::new(), filtered: false, types: PhantomData }
    }
}

impl<I, T: Table<I>, R> CountOptions<I, T, R> {
    pub fn output(mut self, column: Field<'_, R>) -> Self {
        self.output = Some(column.mapping());
        self
    }

    pub fn by(mut self, input: impl InputColumn<I, T>, output: Field<'_, R>) -> Self {
        self.keys.push((input.name(), output.mapping()));
        self
    }

    pub const fn filtered(mut self) -> Self {
        self.filtered = true;
        self
    }

    fn build(self, name: &str, input: T) -> Law<I, R> {
        let mut law = Law::new(name);
        let mut call = with_table(law.call, input, ("input_table", "input_schema"));
        if let Some(output) = self.output {
            call = call.with("output_column", Value::column(&output.column));
            law.projection.push(output);
        }
        if !self.keys.is_empty() {
            let mut pairs = Vec::with_capacity(self.keys.len());
            for (key, field) in self.keys {
                pairs.push((key, ColumnName::new(&field.column)));
                law.projection.push(field);
            }
            call = call.with("by", Value::Pairs(pairs));
        }
        if self.filtered {
            call = call.with("filtered", Value::Flag(true));
        }
        law.call = call;
        law
    }
}

#[must_use]
pub fn preserves_count<I, T: Table<I>, R>(input: T, options: CountOptions<I, T, R>) -> Law<I, R> {
    options.build("preserves_count", input)
}

#[must_use]
pub fn at_most_once<I, T: Table<I>, R>(input: T, options: CountOptions<I, T, R>) -> Law<I, R> {
    options.build("at_most_once", input)
}

#[must_use]
pub fn at_least_once<I, T: Table<I>, R>(input: T, options: CountOptions<I, T, R>) -> Law<I, R> {
    options.build("at_least_once", input)
}

#[must_use]
pub fn preserves_sum<I, T: Table<I>, R>(
    input: T,
    column: impl InputColumn<I, T>,
    output: Field<'_, R>,
    options: CountOptions<I, T, R>,
) -> Law<I, R> {
    let mut law = options.output(output).build("preserves_sum", input);
    law.call = law.call.with("input_column", Value::Column(column.name()));
    law
}
