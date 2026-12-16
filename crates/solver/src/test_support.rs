use std::collections::BTreeSet;

use sqlws_ir::{
    BinaryOp, CivilDate, CivilTime, ColumnName, ColumnRef, Date, Numeric, OutputColumn,
    OutputSchema, RelationalExpression, ScalarExpression, SqlType, TableName, TableQualifier,
    Timestamp,
};
use z3::ast::{Bool, Int};
use z3::{SatResult, Solver};

use crate::error::SolverError;
use crate::sym::{
    NumericKind, SymBool, SymInt, SymNumeric, SymNumericVal, SymRow, SymTable, SymVal,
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
    SymVal::Int(optional_int(value))
}

pub(crate) fn bool_val(value: Option<bool>) -> SymVal {
    SymVal::Bool(value.map_or_else(SymBool::null, |v| SymBool::non_null(Bool::from_bool(v))))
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
    value.map_or_else(SymInt::null, |v| SymInt::non_null(Int::from_i64(v)))
}

pub(crate) fn civil_date(year: i32, month: u8, day: u8) -> Date {
    Date::from_civil(CivilDate::new(year, month, day)).expect("valid civil date")
}

pub(crate) fn civil_timestamp(year: i32, month: u8, day: u8, hour: u8) -> Timestamp {
    let time = CivilTime { hour, ..CivilTime::default() };
    Timestamp::from_civil(CivilDate::new(year, month, day), time).expect("valid civil timestamp")
}

pub(crate) fn col_meta(qualifier: Option<&str>, name: &str, ty: SqlType) -> OutputColumn {
    col_meta_qualified(qualifier.map(|table| TableName::public(table).qualifier()), name, ty)
}

pub(crate) fn col_meta_qualified(
    qualifier: Option<TableQualifier>,
    name: &str,
    ty: SqlType,
) -> OutputColumn {
    OutputColumn { qualifier, name: ColumnName::new(name), ty: ty.into(), nullable: true }
}

pub(crate) fn sym_row(present: bool, vals: Vec<SymVal>) -> SymRow {
    SymRow { present: Bool::from_bool(present), vals }
}

pub(crate) fn sym_table(schema: Vec<OutputColumn>, rows: Vec<SymRow>) -> SymTable {
    SymTable { schema: OutputSchema::from_columns(schema), rows }
}

pub(crate) fn sym_table_with_scopes(
    schema: Vec<OutputColumn>,
    scopes: BTreeSet<TableQualifier>,
    rows: Vec<SymRow>,
) -> SymTable {
    SymTable { schema: OutputSchema::with_scopes(schema, scopes), rows }
}

pub(crate) fn uref(name: &str) -> ColumnRef {
    ColumnRef::unqualified(ColumnName::new(name))
}

pub(crate) fn qref(table: &str, name: &str) -> ColumnRef {
    ColumnRef::qualified(TableName::public(table), ColumnName::new(name))
}

pub(crate) fn column(name: &str) -> ScalarExpression {
    ScalarExpression::Column(uref(name))
}

pub(crate) fn binary(
    op: BinaryOp,
    left: ScalarExpression,
    right: ScalarExpression,
) -> ScalarExpression {
    ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
}

pub(crate) fn scan(table: &str) -> RelationalExpression {
    RelationalExpression::Scan { table: TableName::public(table), alias: None }
}

pub(crate) fn assert_invariant_err<T>(result: &Result<T, SolverError>) {
    let error = result.as_ref().err();
    let invariant = matches!(error, Some(SolverError::InternalInvariant { .. }));
    assert!(invariant, "expected InternalInvariant, got {error:?}");
}

pub(crate) const ALL_SQL_TYPES: [SqlType; 8] = [
    SqlType::Int,
    SqlType::Bool,
    SqlType::Text,
    SqlType::Date,
    SqlType::Timestamp,
    SqlType::TimestampTz,
    SqlType::Numeric,
    SqlType::Opaque,
];

/// SQL three-valued truth, ordered `False < Unknown < True` so that Kleene `AND` is the minimum
/// of its operands and `OR` the maximum.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum TriBool {
    False,
    Unknown,
    True,
}

impl From<bool> for TriBool {
    fn from(value: bool) -> Self {
        if value { Self::True } else { Self::False }
    }
}

pub(crate) fn assert_sym_bool(actual: &SymBool, expected: TriBool, row: &dyn std::fmt::Debug) {
    assert_eq!(eval_z3_bool(&actual.is_null), expected == TriBool::Unknown, "is_null: {row:?}");
    assert_eq!(eval_z3_bool(&actual.is_true()), expected == TriBool::True, "is_true: {row:?}");
    assert_eq!(eval_z3_bool(&actual.is_false()), expected == TriBool::False, "is_false: {row:?}");
    if expected != TriBool::Unknown {
        assert_eq!(eval_z3_bool(&actual.val), expected == TriBool::True, "val: {row:?}");
    }
}

pub(crate) fn assert_unsat(constraints: &[&Bool]) {
    let solver = Solver::new();
    for constraint in constraints {
        solver.assert(*constraint);
    }
    assert_eq!(solver.check(), SatResult::Unsat);
}

pub(crate) fn with_empty_extractor<R>(
    check: impl FnOnce(&mut crate::extract::Extractor<'_>) -> R,
) -> R {
    let solver = Solver::new();
    assert_eq!(solver.check(), SatResult::Sat);
    let model = solver.get_model().expect("empty solver must produce a model");
    let text_domain = crate::text_domain::TextDomain::from_plans([]);
    check(&mut crate::extract::Extractor::new(&model, &text_domain))
}
