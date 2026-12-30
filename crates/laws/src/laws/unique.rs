use std::collections::BTreeSet;

use sqlws_ir::{CellValue, ColumnName, IrError, Message, Piece, Probe, ScalarExpression, SqlType};

use crate::call::{Args, Call, Value};
use crate::example::{Example, ExampleTable, text};
use crate::host::TableRef;
use crate::law::{FailsOn, Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::shared::keys::{key_values, repeated};
use crate::shared::logic::{all, is_not_null};
use crate::shared::options::by::reject_duplicates;
use crate::shared::world::{World, WorldError, key_rows};
use crate::site::Site;

#[derive(Debug, Clone)]
pub(crate) struct Unique {
    columns: Vec<ColumnName>,
    keys: Vec<ScalarExpression>,
    nulls_distinct: bool,
}

#[must_use]
pub fn unique(subject: Option<TableRef>, columns: Vec<ColumnName>, nulls_distinct: bool) -> Call {
    let call = Unique::call_on(subject).with("columns", Value::Columns(columns));
    if nulls_distinct { call.with("nulls_distinct", Value::Flag(true)) } else { call }
}

impl Law for Unique {
    const FAILS_ON: FailsOn = FailsOn::RowPairs;
    const DOC: LawDoc = LawDoc {
        name: "unique",
        meaning: "No two output rows collide on `columns`. Defaults to `nulls_distinct = false`, meaning `NULL`s collide (`IS NOT DISTINCT FROM`), the opposite of PostgreSQL's default `UNIQUE`.",
    };
    const PARAMS: Params = Params {
        positional: &[Param::Columns("columns")],
        options: &[Param::Flag("nulls_distinct")],
        subject: SubjectFields::TABLE,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let columns = args.columns("columns")?;
        let nulls_distinct = args.flag("nulls_distinct")?;
        if columns.is_empty() {
            return Err(IrError::EmptyUniqueColumns.into());
        }
        reject_duplicates(columns.iter())?;
        let keys =
            columns.iter().map(|column| site.subject.col(column)).collect::<Result<_, _>>()?;
        Ok(Self { columns, keys, nulls_distinct })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let mut rows = site.subject.clone();
        // SQL: GROUP BY puts all NULL keys in one group, so NULL keys collide unless
        // nulls_distinct drops the rows whose key holds a NULL.
        if self.nulls_distinct {
            rows = rows.filter(all(self.keys.iter().cloned().map(is_not_null)))?;
        }
        let groups = repeated(rows, &self.columns)?;
        let says = sentence(&self.columns, groups.copies);
        Ok(vec![Probe { rows: groups.rows.into_plan(), says }])
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        let keys = key_rows(world.subject(), &self.columns)?;
        let mut seen = BTreeSet::new();
        Ok(keys
            .into_iter()
            .filter(|key| !(self.nulls_distinct && key.iter().any(|cell| cell.is_null())))
            .all(|key| seen.insert(key)))
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        let names = site.subject.column_names();
        let mut calls: Vec<Call> =
            names.iter().map(|name| call(Value::Columns(vec![name.clone()]))).collect();
        if let [first, second, ..] = names.as_slice() {
            calls.push(call(Value::Columns(vec![first.clone(), second.clone()])));
        }
        calls
    }

    fn examples() -> Vec<Example> {
        let on_a = call(Value::columns(&["a"]));
        let on_a_b = call(Value::columns(&["a", "b"]));
        let on_a_nulls_distinct = on_a.clone().with("nulls_distinct", Value::Flag(true));
        let null_keys = || vec![row(CellValue::Null, "x"), row(CellValue::Null, "y")];
        let one = || CellValue::Int(1);
        vec![
            example("empty_table", vec![], on_a.clone(), true),
            example("duplicate_key", vec![row(one(), "x"), row(one(), "y")], on_a.clone(), false),
            example("duplicate_rows", vec![row(one(), "x"); 2], on_a_b.clone(), false),
            example("two_columns_differ", vec![row(one(), "x"), row(one(), "y")], on_a_b, true),
            example("null_keys_collide", null_keys(), on_a, false),
            example("null_keys_distinct", null_keys(), on_a_nulls_distinct, true),
        ]
    }
}

fn sentence(columns: &[ColumnName], copies: ColumnName) -> Message {
    let mut pieces = key_values("", columns.iter().map(|column| (column.clone(), column.clone())));
    pieces.extend([
        Piece::Text(String::from(": ")),
        Piece::Count(copies),
        Piece::Text(String::from(" rows")),
    ]);
    Message(pieces)
}

fn call(columns: Value) -> Call {
    Unique::call().with("columns", columns)
}

fn example(name: &'static str, rows: Vec<Vec<CellValue>>, call: Call, holds: bool) -> Example {
    let table = ExampleTable::public("t", &[("a", SqlType::Int), ("b", SqlType::Text)], rows);
    Example::new(name, Vec::new(), table, call, holds)
}

fn row(a: CellValue, b: &str) -> Vec<CellValue> {
    vec![a, text(b)]
}
