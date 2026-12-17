use sqlws_ir::{CellValue, ColumnName, Message, Piece, Probe, ScalarExpression, SqlType};

use crate::call::{Args, Call, Value};
use crate::example::{Example, ExampleTable};
use crate::host::TableRef;
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::shared::logic::is_null;
use crate::shared::world::{World, WorldError, cells};
use crate::site::Site;

#[derive(Debug, Clone)]
pub(crate) struct NotNull {
    column: ColumnName,
    cell: ScalarExpression,
}

#[must_use]
pub fn not_null(subject: Option<TableRef>, column: ColumnName) -> Call {
    NotNull::call_on(subject).with("column", Value::Column(column))
}

impl Law for NotNull {
    const DOC: LawDoc =
        LawDoc { name: "not_null", meaning: "Output column `column` is never `NULL`." };
    const PARAMS: Params = Params {
        positional: &[Param::Column("column")],
        options: &[],
        subject: SubjectFields::TABLE,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let column = args.column("column")?;
        let cell = site.subject.col(&column)?;
        Ok(Self { column, cell })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let rows = site.subject.clone().filter(is_null(self.cell.clone()))?;
        let says = Message(vec![Piece::Text(format!("{} is NULL", self.column))]);
        Ok(vec![Probe { rows: rows.into_plan(), says }])
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        Ok(!cells(world.subject(), &self.column)?.into_iter().any(CellValue::is_null))
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        site.subject
            .column_names()
            .into_iter()
            .map(|name| Self::call().with("column", Value::Column(name)))
            .collect()
    }

    fn examples() -> Vec<Example> {
        vec![
            example("empty_table", vec![], true),
            example("null_cell", vec![vec![CellValue::Int(1)], vec![CellValue::Null]], false),
            example("duplicate_rows", vec![vec![CellValue::Int(1)], vec![CellValue::Int(1)]], true),
        ]
    }
}

fn example(name: &'static str, rows: Vec<Vec<CellValue>>, holds: bool) -> Example {
    let table = ExampleTable::public("t", &[("a", SqlType::Int)], rows);
    let call = NotNull::call().with("column", Value::column("a"));
    Example::new(name, Vec::new(), table, call, holds)
}
