use std::collections::BTreeSet;

use sqlws_ir::{
    CivilDate, CivilTime, ColumnName, Date, Numeric, SqlType, TableName, TableQualifier, Timestamp,
};
use z3::ast::{Bool, Int};
use z3::{SatResult, Solver};

use crate::error::SolverError;
use crate::sym::{
    NumericKind, SymBool, SymColMeta, SymInt, SymNumeric, SymNumericVal, SymRow, SymTable, SymVal,
    numeric_literal_val,
};
use crate::z3_ops::real_zero;

pub(crate) fn eval_z3_bool(ast: &Bool) -> bool {
    let solver = Solver::new();
    assert_eq!(solver.check(), SatResult::Sat);
    let model = solver.get_model().expect("satisfiable solver must yield a model");
    let value =
        model.eval(ast, true).and_then(|evaluated| evaluated.as_bool()).expect("bool model");
    let uniqueness = Solver::new();
    uniqueness.assert(if value { ast.not() } else { ast.clone() });
    assert_eq!(uniqueness.check(), SatResult::Unsat);
    value
}

pub(crate) fn eval_z3_int(ast: &Int) -> i64 {
    let solver = Solver::new();
    assert_eq!(solver.check(), SatResult::Sat);
    let model = solver.get_model().expect("satisfiable solver must yield a model");
    let value = model.eval(ast, true).and_then(|evaluated| evaluated.as_i64()).expect("int model");
    let uniqueness = Solver::new();
    uniqueness.assert(ast.eq(Int::from_i64(value)).not());
    assert_eq!(uniqueness.check(), SatResult::Unsat);
    value
}

pub(crate) fn mk_bool(is_null: bool, val: bool) -> SymBool {
    SymBool { is_null: Bool::from_bool(is_null), val: Bool::from_bool(val) }
}

pub(crate) fn mk_int(is_null: bool, val: i64) -> SymInt {
    SymInt { is_null: Bool::from_bool(is_null), val: Int::from_i64(val) }
}

pub(crate) fn int_val(value: Option<i64>) -> SymVal {
    SymVal::Int(match value {
        Some(v) => SymInt::non_null(Int::from_i64(v)),
        None => SymInt::null(),
    })
}

pub(crate) fn bool_val(value: Option<bool>) -> SymVal {
    SymVal::Bool(match value {
        Some(v) => SymBool::non_null(Bool::from_bool(v)),
        None => SymBool::null(),
    })
}

pub(crate) fn text_val(id: Option<i64>) -> SymVal {
    SymVal::Text(optional_int(id))
}

pub(crate) fn opaque_val(id: Option<i64>) -> SymVal {
    SymVal::Opaque(optional_int(id))
}

pub(crate) fn date_val(date: Option<Date>) -> SymVal {
    SymVal::Date(optional_int(date.map(|value| i64::from(value.days()))))
}

pub(crate) fn timestamp_val(timestamp: Option<Timestamp>) -> SymVal {
    SymVal::Timestamp(optional_int(timestamp.map(Timestamp::micros)))
}

pub(crate) fn timestamptz_val(timestamp: Option<Timestamp>) -> SymVal {
    SymVal::TimestampTz(optional_int(timestamp.map(Timestamp::micros)))
}

pub(crate) fn numeric(text: &str) -> Numeric {
    Numeric::parse_output(text).expect("canonical numeric text")
}

pub(crate) fn numeric_sym(text: &str) -> SymNumericVal {
    numeric_literal_val(&numeric(text)).expect("numeric literal encodes")
}

pub(crate) fn numeric_val(text: Option<&str>) -> SymVal {
    SymVal::Numeric(
        text.map_or_else(SymNumeric::null, |text| SymNumeric::non_null(numeric_sym(text))),
    )
}

pub(crate) fn assert_numeric_eq(actual: &SymNumericVal, expected: &str) {
    let differs = Solver::new();
    differs.assert(actual.equals(&numeric_sym(expected)).not());
    assert_eq!(differs.check(), SatResult::Unsat, "numeric value must equal {expected}");
    let non_canonical = Solver::new();
    non_canonical.assert(actual.is_kind(NumericKind::Finite).not());
    non_canonical.assert(actual.finite.eq(real_zero()).not());
    assert_eq!(non_canonical.check(), SatResult::Unsat, "special values keep finite = 0");
}

fn optional_int(value: Option<i64>) -> SymInt {
    match value {
        Some(v) => SymInt::non_null(Int::from_i64(v)),
        None => SymInt::null(),
    }
}

pub(crate) fn civil_date(year: i32, month: u8, day: u8) -> Date {
    Date::from_civil(CivilDate::new(year, month, day)).expect("valid civil date")
}

pub(crate) fn civil_timestamp(year: i32, month: u8, day: u8, hour: u8) -> Timestamp {
    let time = CivilTime { hour, ..CivilTime::default() };
    Timestamp::from_civil(CivilDate::new(year, month, day), time).expect("valid civil timestamp")
}

pub(crate) fn col_meta(qualifier: Option<&str>, name: &str, ty: SqlType) -> SymColMeta {
    SymColMeta {
        qualifier: qualifier.map(|table| TableName::public(table).qualifier()),
        name: ColumnName::new(name),
        ty,
        numeric_typmod: None,
    }
}

pub(crate) fn col_meta_qualified(
    qualifier: Option<TableQualifier>,
    name: &str,
    ty: SqlType,
) -> SymColMeta {
    SymColMeta { qualifier, name: ColumnName::new(name), ty, numeric_typmod: None }
}

pub(crate) fn sym_row(present: bool, vals: Vec<SymVal>) -> SymRow {
    SymRow { present: Bool::from_bool(present), vals }
}

pub(crate) fn sym_table(schema: Vec<SymColMeta>, rows: Vec<SymRow>) -> SymTable {
    let scopes = schema.iter().filter_map(|col| col.qualifier.clone()).collect();
    SymTable { schema, scopes, rows }
}

pub(crate) fn sym_table_with_scopes(
    schema: Vec<SymColMeta>,
    scopes: BTreeSet<TableQualifier>,
    rows: Vec<SymRow>,
) -> SymTable {
    SymTable { schema, scopes, rows }
}

pub(crate) fn assert_invariant_err<T>(result: &Result<T, SolverError>) {
    match result {
        Ok(_) => panic!("expected InternalInvariant, got Ok"),
        Err(SolverError::InternalInvariant { .. }) => {}
        Err(
            other @ (SolverError::Ir(_)
            | SolverError::PatternLimit
            | SolverError::ModelMissing
            | SolverError::ModelEvaluationFailed { .. }
            | SolverError::IntegerParseFailed { .. }
            | SolverError::ValueOutOfDomain { .. }
            | SolverError::RealParseFailed { .. }
            | SolverError::NumericKindOutOfDomain { .. }
            | SolverError::SolverUnknown { .. }),
        ) => panic!("expected InternalInvariant, got {other:?}"),
    }
}
