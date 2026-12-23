use std::collections::BTreeSet;

use sqlws_ir::{
    CellValue, ColumnName, Message, Numeric, Piece, Prerequisite, Probe, StatementErrors, TableName,
};

use crate::call::{Args, Call, Value};
use crate::division::{Raising, open_probe};
use crate::example::{Example, int_table};
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::relation::Relation;
use crate::shared::logic::{always, eq, int, is_not_null, is_true, not};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EmptyResult {
    Zero,
    Null,
    NoRows,
}

impl EmptyResult {
    const ALL: [Self; 3] = [Self::Zero, Self::Null, Self::NoRows];

    const fn keyword(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::Null => "null",
            Self::NoRows => "no_rows",
        }
    }

    fn bind(args: &mut Args<'_>) -> Result<Self, LawError> {
        let word = args.keyword("expected")?;
        Self::ALL.into_iter().find(|value| value.keyword() == word).ok_or_else(|| {
            LawError::WrongKind {
                law: OnEmpty::name(),
                field: "expected",
                expected: "one of the declared keywords",
            }
        })
    }
}

#[derive(Debug)]
pub(crate) struct OnEmpty {
    expected: EmptyResult,
    inputs: BTreeSet<TableName>,
}

impl Law for OnEmpty {
    const DOC: LawDoc = LawDoc {
        name: "on_empty",
        meaning: "Checks the result when every source table is empty. `zero` and `null` require one row and one column. `no_rows` accepts any width. Uses mathematical integers and does not check overflow.",
    };

    const PARAMS: Params = Params {
        positional: &[Param::Keyword {
            field: "expected",
            choices: &[
                EmptyResult::Zero.keyword(),
                EmptyResult::Null.keyword(),
                EmptyResult::NoRows.keyword(),
            ],
        }],
        options: &[],
        subject: SubjectFields::TABLE,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let inputs = site.subject.plan().scanned_tables().into_iter().cloned().collect();
        Ok(Self { expected: EmptyResult::bind(args)?, inputs })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let result = site.subject;
        if self.expected == EmptyResult::NoRows {
            return Ok(vec![self.row_count(result, 0)?]);
        }
        let columns = &result.columns().columns;
        let [column] = columns.as_slice() else {
            let rows = result.clone().count_rows(ColumnName::new("rows"))?;
            let detail = format!("expected one column on empty input, got {}", columns.len());
            return Ok(vec![self.probe(rows, vec![Piece::Text(detail)])?]);
        };
        let value = result.col(&column.name)?;
        let wrong = match self.expected {
            EmptyResult::Null => is_not_null(value),
            EmptyResult::Zero if column.ty.sql.is_numeric() => not(is_true(eq(value, int(0)))),
            EmptyResult::Zero | EmptyResult::NoRows => always(),
        };
        let rows = result.clone().filter(wrong)?;
        let detail = format!("expected {} on empty input, got ", self.expected.keyword());
        let mismatch =
            self.probe(rows, vec![Piece::Text(detail), Piece::Value(column.name.clone())])?;
        Ok(vec![self.row_count(result, 1)?, mismatch])
    }

    fn errors(&self, site: &Site<'_>) -> Result<Option<StatementErrors>, LawError> {
        let raising = Raising::of_query(site)?;
        let probes = raising.rows().iter().map(|rows| {
            let rows = self.inputs.iter().try_fold(rows.clone(), Relation::when_empty)?;
            Ok(open_probe(rows))
        });
        let unfinished = Prerequisite {
            reason:
                "a division by zero stops the query on empty input. Guard the divisor with NULLIF"
                    .to_owned(),
            probes: probes.collect::<Result<_, LawError>>()?,
        };
        Ok(Raising::errors([raising], Some(unfinished)))
    }

    fn reads_every_column(&self) -> bool {
        self.expected != EmptyResult::NoRows
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        for input in &self.inputs {
            if !world.table(input)?.rows.is_empty() {
                return Ok(true);
            }
        }
        let rows = &world.subject().rows;
        if self.expected == EmptyResult::NoRows {
            return Ok(rows.is_empty());
        }
        let [row] = rows.as_slice() else { return Ok(false) };
        let [value] = row.cells.as_slice() else { return Ok(false) };
        Ok(match self.expected {
            EmptyResult::Null => value.is_null(),
            EmptyResult::Zero => {
                matches!(value, CellValue::Int(0))
                    || matches!(value, CellValue::Numeric(Numeric::Finite(n)) if n.is_zero())
            }
            EmptyResult::NoRows => false,
        })
    }

    fn candidates(_site: &Site<'_>) -> Vec<Call> {
        EmptyResult::ALL.map(call).into()
    }

    fn examples() -> Vec<Example> {
        let example = |name, rows: &[[Option<i128>; 1]], expected, holds| {
            let subject = int_table("t", ["score"], rows);
            Example::new(name, Vec::new(), subject, call(expected), holds)
        };
        vec![
            example("empty", &[], EmptyResult::NoRows, true),
            example("missing_zero", &[], EmptyResult::Zero, false),
            example("missing_null", &[], EmptyResult::Null, false),
            example("populated", &[[None]; 2], EmptyResult::Zero, true),
        ]
    }
}

impl OnEmpty {
    fn row_count(&self, result: &Relation<'_>, expected: i64) -> Result<Probe, LawError> {
        let name = ColumnName::new("actual_rows");
        let count = result.clone().count_rows(name.clone())?;
        let wrong = not(is_true(eq(count.col(&name)?, int(expected))));
        let expected = if expected == 1 { "one row" } else { "no rows" };
        let detail = format!("expected {expected} on empty input, got ");
        self.probe(count.filter(wrong)?, vec![Piece::Text(detail), Piece::Count(name)])
    }

    fn probe(&self, rows: Relation<'_>, pieces: Vec<Piece>) -> Result<Probe, LawError> {
        let rows = self.inputs.iter().try_fold(rows, Relation::when_empty)?;
        Ok(Probe { rows: rows.into_plan(), says: Message(pieces) })
    }
}

fn call(expected: EmptyResult) -> Call {
    OnEmpty::call().with("expected", Value::Keyword(expected.keyword()))
}
