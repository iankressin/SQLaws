use sqlws_ir::{
    ColumnName, ColumnType, Message, OutputColumn, OutputSchema, Piece, Probe, SqlType,
};

use crate::call::{Args, Call, Value};
use crate::example::{Example, int_table};
use crate::law::{Evidence, Law, LawDoc, LawError};
use crate::output::{OutputContract, identifier, type_name};
use crate::params::{Param, Params, SubjectFields};
use crate::shared::logic::{always, not};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

#[derive(Debug)]
pub(crate) struct Returns {
    expected: OutputContract,
    actual: OutputSchema,
}

impl Law for Returns {
    const EVIDENCE: Evidence = Evidence::Schema;

    const DOC: LawDoc = LawDoc {
        name: "returns",
        meaning: "Checks the column count, ordered names, or ordered names and types, even on empty input. Type names are case-insensitive. `int`, `bigint`, `int8`, `smallint`, `int2` and `int4` all match and display as `integer` regardless of width. `varchar` matches and displays as `text`. `varchar(n)` is unsupported. Numeric precision and scale must match exactly. Use `not_null` separately.",
    };

    const PARAMS: Params = Params {
        positional: &[Param::Output("output")],
        options: &[],
        subject: SubjectFields::TABLE,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let contract = args.output("output")?;
        let output = site.host.query_output(site.subject)?;
        Ok(Self { expected: contract, actual: output.clone() })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let rows = site.subject.clone().count_rows(ColumnName::new("rows"))?;
        let (rows, says) = match self.expected.mismatch(&self.actual) {
            Some(detail) => (rows, Message(vec![Piece::Text(detail)])),
            None => (rows.filter(not(always()))?, Message(Vec::new())),
        };
        Ok(vec![Probe { rows: rows.into_plan(), says }])
    }

    fn holds(&self, _world: &World<'_>) -> Result<bool, WorldError> {
        let columns = &self.actual.columns;
        Ok(match &self.expected {
            OutputContract::Width(width) => columns.len() == *width,
            OutputContract::Names(names) => columns.iter().map(|column| &column.name).eq(names),
            OutputContract::Typed(expected) => columns
                .iter()
                .map(|column| (&column.name, column.ty.sql, column.ty.typmod))
                .eq(expected.iter().map(|(name, ty)| (name, ty.sql, ty.typmod))),
        })
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        let Ok(output) = site.host.query_output(site.subject) else { return Vec::new() };
        let names: Vec<_> = output.columns.iter().map(|column| column.name.clone()).collect();
        vec![call(OutputContract::Width(names.len())), call(OutputContract::Names(names))]
    }

    fn examples() -> Vec<Example> {
        let typed = |ty: SqlType| OutputContract::Typed(vec![(ColumnName::new("id"), ty.into())]);
        let names = OutputContract::Names(vec![ColumnName::new("id")]);
        vec![
            example("empty_table", &[], OutputContract::Width(1), true),
            example("wrong_count", &[], OutputContract::Width(2), false),
            example("duplicates", &[[Some(1)]; 2], names, true),
            example("null_cell", &[[None]], typed(SqlType::Int), true),
            example("wrong_type", &[[None]], typed(SqlType::Text), false),
        ]
    }
}

fn call(contract: OutputContract) -> Call {
    Returns::call().with("output", Value::Output(contract))
}

fn example(
    name: &'static str,
    rows: &[[Option<i128>; 1]],
    contract: OutputContract,
    holds: bool,
) -> Example {
    let table = int_table("t", ["id"], rows);
    Example::new(name, Vec::new(), table, call(contract), holds)
}

impl OutputContract {
    fn width(&self) -> usize {
        match self {
            Self::Width(n) => *n,
            Self::Names(names) => names.len(),
            Self::Typed(columns) => columns.len(),
        }
    }

    fn mismatch(&self, actual: &OutputSchema) -> Option<String> {
        let expected = self.width();
        let found = actual.columns.len();
        if found != expected {
            return Some(format!("expected {expected} output columns, found {found}"));
        }
        let columns = actual.columns.iter().enumerate();
        match self {
            Self::Width(_) => None,
            Self::Names(names) => columns
                .zip(names)
                .find_map(|((index, column), name)| name_mismatch(index, column, name)),
            Self::Typed(expected) => {
                columns.zip(expected).find_map(|((index, column), (name, ty))| {
                    name_mismatch(index, column, name).or_else(|| type_mismatch(index, column, *ty))
                })
            }
        }
    }
}

fn name_mismatch(index: usize, column: &OutputColumn, expected: &ColumnName) -> Option<String> {
    (&column.name != expected).then(|| {
        format!(
            "column {} is named {}, expected {}",
            index + 1,
            identifier(&column.name),
            identifier(expected)
        )
    })
}

fn type_mismatch(index: usize, column: &OutputColumn, expected: ColumnType) -> Option<String> {
    let actual = column.ty;
    (actual.sql != expected.sql || actual.typmod != expected.typmod).then(|| {
        format!(
            "column {} ({}) has type {}, expected {}",
            index + 1,
            identifier(&column.name),
            type_name(actual),
            type_name(expected)
        )
    })
}
