use std::marker::PhantomData;

use sqlws_frontend::application::{AxiomCall, Call, Value};
use sqlws_ir::{ColumnName, LawName};

use super::keys::{InputColumn, SqlNames, Table, with_table};

#[derive(Clone, Debug)]
#[must_use]
pub struct Axiom<I = SqlNames> {
    pub(super) call: Call,
    pub(super) reason: Option<String>,
    inputs: PhantomData<fn(I)>,
}

impl From<AxiomCall> for Axiom {
    fn from(AxiomCall(call): AxiomCall) -> Self {
        Self::from_call(call)
    }
}

impl<I> Axiom<I> {
    fn new(name: &str) -> Self {
        Self::from_call(Call::new(LawName::new(name)))
    }

    const fn from_call(call: Call) -> Self {
        Self { call, reason: None, inputs: PhantomData }
    }

    fn table(mut self, table: impl Table<I>, names: (&str, &str)) -> Self {
        self.call = with_table(self.call, table, names);
        self
    }

    fn on(self, table: impl Table<I>) -> Self {
        self.table(table, ("table", "schema"))
    }

    fn with(mut self, field: &str, value: Value) -> Self {
        self.call = self.call.with(field, value);
        self
    }

    pub fn because(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

pub fn unique<I, T: Table<I>>(table: T, key: impl InputColumn<I, T>) -> Axiom<I> {
    unique_by(table, [key])
}

pub fn unique_by<I, T: Table<I>, C: InputColumn<I, T>>(
    table: T,
    keys: impl IntoIterator<Item = C>,
) -> Axiom<I> {
    let columns = keys.into_iter().map(InputColumn::name).collect();
    Axiom::new("unique").on(table).with("columns", Value::Columns(columns))
}

pub fn unique_nulls_distinct<I, T: Table<I>, C: InputColumn<I, T>>(
    table: T,
    keys: impl IntoIterator<Item = C>,
) -> Axiom<I> {
    unique_by(table, keys).with("nulls_distinct", Value::Flag(true))
}

pub fn not_null<I, T: Table<I>>(table: T, column: impl InputColumn<I, T>) -> Axiom<I> {
    Axiom::new("not_null").on(table).with("column", Value::Column(column.name()))
}

pub fn finite<I, T: Table<I>>(table: T, column: impl InputColumn<I, T>) -> Axiom<I> {
    Axiom::new("finite").on(table).with("column", Value::Column(column.name()))
}

pub fn foreign_key<I, T: Table<I>, U: Table<I>>(
    child: T,
    from: impl InputColumn<I, T>,
    parent: U,
    to: impl InputColumn<I, U>,
) -> Axiom<I> {
    Axiom::new("foreign_key")
        .table(child, ("child_table", "child_schema"))
        .with("child_column", Value::Column(from.name()))
        .table(parent, ("parent_table", "parent_schema"))
        .with("parent_column", Value::Column(to.name()))
}

#[derive(Debug)]
#[must_use]
pub struct Interval<I, T> {
    start: ColumnName,
    end: ColumnName,
    by: Vec<ColumnName>,
    types: PhantomData<fn(I, T)>,
}

impl<I, T: Table<I>> Interval<I, T> {
    pub fn new(start: impl InputColumn<I, T>, end: impl InputColumn<I, T>) -> Self {
        Self { start: start.name(), end: end.name(), by: Vec::new(), types: PhantomData }
    }

    pub fn by(mut self, key: impl InputColumn<I, T>) -> Self {
        self.by.push(key.name());
        self
    }
}

pub fn no_overlap<I, T: Table<I>>(table: T, interval: Interval<I, T>) -> Axiom<I> {
    Axiom::new("no_overlap")
        .on(table)
        .with("start", Value::Column(interval.start))
        .with("end", Value::Column(interval.end))
        .with("by", Value::Columns(interval.by))
}

#[derive(Debug)]
#[must_use]
pub struct Totals<I, T, U> {
    input: T,
    output: U,
    keys: Vec<(ColumnName, ColumnName)>,
    types: PhantomData<fn(I)>,
}

impl<I, T: Table<I>, U: Table<I>> Totals<I, T, U> {
    pub fn new(input: T, output: U) -> Self {
        Self { input, output, keys: Vec::new(), types: PhantomData }
    }

    pub fn by(mut self, from: impl InputColumn<I, T>, to: impl InputColumn<I, U>) -> Self {
        self.keys.push((from.name(), to.name()));
        self
    }

    fn build(self, name: &str) -> Axiom<I> {
        Axiom::new(name)
            .table(self.input, ("input_table", "input_schema"))
            .table(self.output, ("output_table", "output_schema"))
            .with("by", Value::Pairs(self.keys))
    }

    pub fn preserves_count(self) -> Axiom<I> {
        self.build("preserves_count")
    }

    pub fn at_most_once(self) -> Axiom<I> {
        self.build("at_most_once")
    }

    pub fn at_most_once_in(self, output: impl InputColumn<I, U>) -> Axiom<I> {
        self.at_most_once().with("output_column", Value::Column(output.name()))
    }

    pub fn at_least_once(self) -> Axiom<I> {
        self.build("at_least_once")
    }

    pub fn at_least_once_in(self, output: impl InputColumn<I, U>) -> Axiom<I> {
        self.at_least_once().with("output_column", Value::Column(output.name()))
    }

    pub fn preserves_count_in(self, output: impl InputColumn<I, U>) -> Axiom<I> {
        self.preserves_count().with("output_column", Value::Column(output.name()))
    }

    pub fn preserves_sum(
        self,
        input: impl InputColumn<I, T>,
        output: impl InputColumn<I, U>,
    ) -> Axiom<I> {
        self.build("preserves_sum")
            .with("input_column", Value::Column(input.name()))
            .with("output_column", Value::Column(output.name()))
    }
}
