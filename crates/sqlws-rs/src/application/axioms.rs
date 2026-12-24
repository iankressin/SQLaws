use std::marker::PhantomData;

use sqlws_frontend::application::{AxiomCall, Call, calls};
use sqlws_ir::ColumnName;

use super::keys::{InputColumn, SqlNames, Table, table_ref};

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
    const fn from_call(call: Call) -> Self {
        Self { call, reason: None, inputs: PhantomData }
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
    Axiom::from_call(calls::unique(Some(table_ref(table)), columns, false))
}

pub fn unique_nulls_distinct<I, T: Table<I>, C: InputColumn<I, T>>(
    table: T,
    keys: impl IntoIterator<Item = C>,
) -> Axiom<I> {
    let columns = keys.into_iter().map(InputColumn::name).collect();
    Axiom::from_call(calls::unique(Some(table_ref(table)), columns, true))
}

pub fn not_null<I, T: Table<I>>(table: T, column: impl InputColumn<I, T>) -> Axiom<I> {
    Axiom::from_call(calls::not_null(Some(table_ref(table)), column.name()))
}

pub fn finite<I, T: Table<I>>(table: T, column: impl InputColumn<I, T>) -> Axiom<I> {
    Axiom::from_call(calls::finite(Some(table_ref(table)), column.name()))
}

pub fn foreign_key<I, T: Table<I>, U: Table<I>>(
    child: T,
    from: impl InputColumn<I, T>,
    parent: U,
    to: impl InputColumn<I, U>,
) -> Axiom<I> {
    Axiom::from_call(calls::foreign_key(
        table_ref(child),
        from.name(),
        table_ref(parent),
        to.name(),
    ))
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
    Axiom::from_call(calls::no_overlap(
        Some(table_ref(table)),
        interval.start,
        interval.end,
        interval.by,
    ))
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

    fn comparison(self) -> calls::Comparison {
        calls::Comparison {
            input: table_ref(self.input),
            more_inputs: Vec::new(),
            subject: Some(table_ref(self.output)),
            by: self.keys,
            filtered: false,
        }
    }

    pub fn preserves_count(self) -> Axiom<I> {
        Axiom::from_call(calls::preserves_count(self.comparison(), None))
    }

    pub fn at_most_once(self) -> Axiom<I> {
        Axiom::from_call(calls::at_most_once(self.comparison(), None))
    }

    pub fn at_most_once_in(self, output: impl InputColumn<I, U>) -> Axiom<I> {
        Axiom::from_call(calls::at_most_once(self.comparison(), Some(output.name())))
    }

    pub fn at_least_once(self) -> Axiom<I> {
        Axiom::from_call(calls::at_least_once(self.comparison(), None))
    }

    pub fn at_least_once_in(self, output: impl InputColumn<I, U>) -> Axiom<I> {
        Axiom::from_call(calls::at_least_once(self.comparison(), Some(output.name())))
    }

    pub fn preserves_count_in(self, output: impl InputColumn<I, U>) -> Axiom<I> {
        Axiom::from_call(calls::preserves_count(self.comparison(), Some(output.name())))
    }

    pub fn preserves_sum(
        self,
        input: impl InputColumn<I, T>,
        output: impl InputColumn<I, U>,
    ) -> Axiom<I> {
        Axiom::from_call(calls::preserves_sum(self.comparison(), input.name(), output.name()))
    }
}
