use sqlws_ir::{
    CellValue, ColumnName, Literal, Message, Numeric, Piece, Probe, ScalarExpression, SqlType,
};

use crate::call::{Args, Call, Value};
use crate::example::{Example, ExampleTable};
use crate::host::TableRef;
use crate::law::{DuckDb, Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::shared::logic::{TwoValued, any, eq, is_null, is_true};
use crate::shared::world::{World, WorldError, cells};
use crate::site::Site;

const NOT_FINITE: [Numeric; 3] = [Numeric::NaN, Numeric::Infinity, Numeric::NegInfinity];

#[derive(Debug, Clone)]
pub(crate) struct Finite {
    column: ColumnName,
    cell: ScalarExpression,
    ty: SqlType,
}

#[must_use]
pub fn check_finite(subject: Option<TableRef>, column: ColumnName) -> Call {
    Finite::call_on(subject).with("column", Value::Column(column))
}

impl Law for Finite {
    const DOC: LawDoc = LawDoc {
        name: "finite",
        meaning: "For `int` output, this is equivalent to `not_null(column)`. For `numeric` \
                  output, it rejects `NULL`, `NaN`, `Infinity` and `-Infinity`.",
    };
    const PARAMS: Params = Params {
        positional: &[Param::Column("column")],
        options: &[],
        subject: SubjectFields::TABLE,
    };
    const DUCKDB: DuckDb = DuckDb::CannotJudge;

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let column = args.column("column")?;
        let actual = site.subject.column_type(&column)?;
        if !actual.is_numeric() {
            return Err(LawError::NotNumeric { law: Self::name(), column, actual });
        }
        let cell = site.subject.col(&column)?;
        Ok(Self { column, cell, ty: actual })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let rows = site.subject.clone().filter(not_finite(&self.cell, self.ty))?;
        let says = Message(vec![
            Piece::Text(format!("{} is ", self.column)),
            Piece::Value(self.column.clone()),
        ]);
        Ok(vec![Probe { rows: rows.into_plan(), says }])
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        let column = cells(world.subject(), &self.column)?;
        Ok(column.into_iter().all(is_finite))
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        site.subject
            .columns()
            .columns
            .iter()
            .filter(|column| column.ty.sql == SqlType::Numeric)
            .map(|column| Self::call().with("column", Value::Column(column.name.clone())))
            .collect()
    }

    fn examples() -> Vec<Example> {
        let integer = |name, cells, holds| example(name, SqlType::Int, cells, holds);
        let numeric = |name, cells, holds| example(name, SqlType::Numeric, cells, holds);
        let nan = || CellValue::Numeric(Numeric::NaN);
        vec![
            integer("empty_integers", vec![], true),
            integer("integer_rows", vec![CellValue::Int(-1), CellValue::Int(0)], true),
            integer("duplicate_integers", vec![CellValue::Int(2); 2], true),
            integer("null_integer", vec![CellValue::Int(1), CellValue::Null], false),
            numeric("empty_table", vec![], true),
            numeric("finite_rows", vec![finite(0), finite(-1)], true),
            numeric("duplicate_rows", vec![finite(2), finite(2)], true),
            numeric("null_cell", vec![finite(1), CellValue::Null], false),
            numeric("nan", vec![finite(1), nan()], false),
            numeric("infinity", vec![CellValue::Numeric(Numeric::Infinity)], false),
            numeric("negative_infinity", vec![CellValue::Numeric(Numeric::NegInfinity)], false),
            numeric("duplicate_nan", vec![nan(), nan()], false),
        ]
    }
}

fn not_finite(cell: &ScalarExpression, ty: SqlType) -> TwoValued {
    let null = is_null(cell.clone());
    if ty == SqlType::Int {
        return null;
    }
    // PostgreSQL: numeric equality treats NaN as equal to NaN, so `cell = 'NaN'` finds it.
    let equal_to_special = NOT_FINITE
        .map(|value| is_true(eq(cell.clone(), ScalarExpression::Literal(Literal::Numeric(value)))));
    any([null].into_iter().chain(equal_to_special))
}

const fn is_finite(cell: &CellValue) -> bool {
    match cell {
        CellValue::Int(_) | CellValue::Numeric(Numeric::Finite(_)) => true,
        CellValue::Numeric(Numeric::NegInfinity | Numeric::Infinity | Numeric::NaN)
        | CellValue::Null
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::Timestamp(_)
        | CellValue::TimestampTz(_)
        | CellValue::Opaque(_) => false,
    }
}

fn example(name: &'static str, ty: SqlType, cells: Vec<CellValue>, holds: bool) -> Example {
    let rows = cells.into_iter().map(|cell| vec![cell]).collect();
    let table = ExampleTable::public("t", &[("x", ty)], rows);
    let call = Finite::call().with("column", Value::column("x"));
    Example::new(name, Vec::new(), table, call, holds)
}

fn finite(value: i64) -> CellValue {
    CellValue::Numeric(Numeric::from_i64(value))
}
