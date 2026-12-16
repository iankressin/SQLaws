use std::fmt::Debug;

pub(crate) use std::collections::BTreeSet;

pub(crate) use sqlws_ir::*;
use z3::Model;
pub(crate) use z3::ast::{Ast, Bool, Int, Real};
pub(crate) use z3::{SatResult, Solver};

pub(crate) use crate::domain::{DecimalRefinement, InputDomain};
pub(crate) use crate::error::SolverError;
use crate::extract::Extractor;
pub(crate) use crate::sym::{
    NumericKind, SymBool, SymInputs, SymInt, SymNumeric, SymNumericVal, SymRow, SymTable, SymVal,
    numeric_literal_val,
};
pub(crate) use crate::text_domain::TextDomain;
pub(crate) use crate::z3_ops::{pow10_int, real_zero};

fn empty_model() -> Model {
    let solver = Solver::new();
    assert_eq!(solver.check(), SatResult::Sat);
    solver.get_model().expect("satisfiable solver must yield a model")
}

pub(crate) fn eval_z3_bool(ast: &Bool) -> bool {
    ast.simplify().as_bool().unwrap_or_else(|| {
        let value = empty_model().eval(ast, true).and_then(|value| value.as_bool()).expect("bool");
        assert_unsat([ast.eq(Bool::from_bool(value)).not()]);
        value
    })
}

pub(crate) fn eval_z3_int(ast: &Int) -> i64 {
    ast.simplify().as_i64().unwrap_or_else(|| {
        let value = empty_model().eval(ast, true).and_then(|value| value.as_i64()).expect("int");
        assert_unsat([ast.eq(Int::from_i64(value)).not()]);
        value
    })
}

pub(crate) fn check(constraints: &[Bool], extra: impl IntoIterator<Item = Bool>) -> SatResult {
    let solver = Solver::new();
    for constraint in constraints.iter().cloned().chain(extra) {
        solver.assert(&constraint);
    }
    solver.check()
}

pub(crate) fn assert_unsat(constraints: impl IntoIterator<Item = Bool>) {
    assert_eq!(check(&[], constraints), SatResult::Unsat);
}

pub(crate) fn mk_bool(is_null: bool, val: bool) -> SymBool {
    SymBool { is_null: Bool::from_bool(is_null), val: Bool::from_bool(val) }
}

pub(crate) fn mk_int(is_null: bool, val: i64) -> SymInt {
    SymInt { is_null: Bool::from_bool(is_null), val: Int::from_i64(val) }
}

fn optional_int(value: Option<i64>) -> SymInt {
    value.map_or_else(SymInt::null, |v| SymInt::non_null(Int::from_i64(v)))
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
    let value = text.map_or_else(SymNumeric::null, |text| SymNumeric::non_null(numeric_sym(text)));
    SymVal::Numeric(value)
}

pub(crate) fn assert_numeric_eq(actual: &SymNumericVal, expected: &str) {
    let equal = actual.equals(&numeric_sym(expected));
    assert!(eval_z3_bool(&equal), "numeric value must equal {expected}");
    let canonical =
        Bool::or(&[&actual.is_kind(NumericKind::Finite), &actual.finite.eq(real_zero())]);
    assert!(eval_z3_bool(&canonical), "special values keep finite = 0");
}

pub(crate) fn assert_same_val(actual: &SymVal, expected: &SymVal) {
    let same = actual.is_not_distinct_from(expected).expect("values of the same type");
    assert!(eval_z3_bool(&same), "{actual:?} is distinct from {expected:?}");
}

pub(crate) fn assert_vals(actual: &[SymVal], expected: &[SymVal]) {
    assert_eq!(actual.len(), expected.len());
    actual.iter().zip(expected).for_each(|(actual, expected)| assert_same_val(actual, expected));
}

pub(crate) fn civil_date(year: i32, month: u8, day: u8) -> Date {
    Date::from_civil(CivilDate::new(year, month, day)).expect("valid civil date")
}

pub(crate) fn civil_timestamp(year: i32, month: u8, day: u8, hour: u8) -> Timestamp {
    let time = CivilTime { hour, ..CivilTime::default() };
    Timestamp::from_civil(CivilDate::new(year, month, day), time).expect("valid civil timestamp")
}

pub(crate) fn column_def(name: &str, ty: SqlType, nullable: bool) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty: ty.into(), nullable }
}

pub(crate) fn catalog<const N: usize>(tables: [(&str, Vec<ColumnDef>); N]) -> Catalog {
    let table = |(name, columns)| (TableName::public(name), TableSchema { columns });
    Catalog { tables: tables.into_iter().map(table).collect() }
}

pub(crate) fn col_meta(qualifier: Option<&str>, name: &str, ty: SqlType) -> OutputColumn {
    let qualifier = qualifier.map(|table| TableName::public(table).qualifier());
    OutputColumn { qualifier, name: ColumnName::new(name), ty: ty.into(), nullable: true }
}

pub(crate) fn scoped_col(qualifier: TableQualifier, name: &str, ty: SqlType) -> OutputColumn {
    OutputColumn { qualifier: Some(qualifier), ..col_meta(None, name, ty) }
}

pub(crate) fn sym_row(present: bool, vals: Vec<SymVal>) -> SymRow {
    SymRow { present: Bool::from_bool(present), vals }
}

pub(crate) fn sym_table(schema: Vec<OutputColumn>, rows: Vec<SymRow>) -> SymTable {
    SymTable { schema: OutputSchema::from_columns(schema), rows }
}

pub(crate) fn uref(name: &str) -> ColumnRef {
    ColumnRef::unqualified(ColumnName::new(name))
}

pub(crate) fn qref(table: &str, name: &str) -> ColumnRef {
    qref_in(TableName::public(table), name)
}

pub(crate) fn qref_in(qualifier: impl Into<TableQualifier>, name: &str) -> ColumnRef {
    ColumnRef::qualified(qualifier, ColumnName::new(name))
}

pub(crate) type Expr = ScalarExpression;
pub(crate) type Plan = RelationalExpression;

pub(crate) fn lit(literal: Literal) -> Expr {
    ScalarExpression::Literal(literal)
}

pub(crate) fn lit_null() -> Expr {
    lit(Literal::Null)
}

pub(crate) fn lit_typed_null(ty: SqlType) -> Expr {
    lit(Literal::TypedNull(ty))
}

pub(crate) fn lit_int(value: i64) -> Expr {
    lit(Literal::Int(value))
}

pub(crate) fn lit_bool(value: bool) -> Expr {
    lit(Literal::Bool(value))
}

pub(crate) fn lit_text(value: &str) -> Expr {
    lit(Literal::Text(value.to_owned()))
}

pub(crate) fn lit_numeric(text: &str) -> Expr {
    lit(Literal::Numeric(numeric(text)))
}

pub(crate) fn column(col_ref: ColumnRef) -> Expr {
    ScalarExpression::Column(col_ref)
}

pub(crate) fn col(name: &str) -> Expr {
    column(uref(name))
}

pub(crate) fn qcol(table: &str, name: &str) -> Expr {
    column(qref(table, name))
}

pub(crate) fn un(op: UnaryOp, expr: Expr) -> Expr {
    ScalarExpression::Unary { op, expr: Box::new(expr) }
}

pub(crate) fn bin(op: BinaryOp, left: Expr, right: Expr) -> Expr {
    ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
}

pub(crate) fn eq(left: Expr, right: Expr) -> Expr {
    bin(BinaryOp::Eq, left, right)
}

pub(crate) fn scan(table: &str) -> Plan {
    RelationalExpression::Scan { table: TableName::public(table), alias: None }
}

pub(crate) fn filter(input: Plan, predicate: Expr) -> Plan {
    RelationalExpression::Filter { input: Box::new(input), predicate }
}

pub(crate) fn project(input: Plan, items: Vec<(Expr, impl Into<String>)>) -> Plan {
    let item = |(expr, alias)| ProjectionItem { expr, alias: ColumnName::new(alias) };
    let items = items.into_iter().map(item).collect();
    RelationalExpression::Project { input: Box::new(input), items }
}

pub(crate) fn join(kind: JoinKind, left: Plan, right: Plan, on: Expr) -> Plan {
    RelationalExpression::Join { kind, left: Box::new(left), right: Box::new(right), on }
}

pub(crate) fn count_star(alias: &str) -> AggregateExpression {
    AggregateExpression { op: AggOp::count_star(), alias: ColumnName::new(alias) }
}

pub(crate) fn assert_invariant_err<T>(result: &Result<T, SolverError>) {
    let error = result.as_ref().err();
    let invariant = matches!(error, Some(SolverError::InternalInvariant { .. }));
    assert!(invariant, "expected InternalInvariant, got {error:?}");
}

pub(crate) const ALL_SQL_TYPES: [SqlType; 8] = {
    use SqlType::{Bool, Date, Int, Numeric, Opaque, Text, Timestamp, TimestampTz};
    [Int, Bool, Text, Date, Timestamp, TimestampTz, Numeric, Opaque]
};

/// SQL three-valued truth, ordered `False < Unknown < True` so that Kleene `AND` is the minimum
/// of its operands and `OR` the maximum.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum TriBool {
    False,
    Unknown,
    True,
}

impl TriBool {
    pub(crate) fn kleene_not(self) -> Self {
        match self {
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
            Self::True => Self::False,
        }
    }
}

impl From<bool> for TriBool {
    fn from(holds: bool) -> Self {
        if holds { Self::True } else { Self::False }
    }
}

pub(crate) fn assert_sym_bool(actual: &SymBool, expected: TriBool, row: &dyn Debug) {
    assert_eq!(eval_z3_bool(&actual.is_null), expected == TriBool::Unknown, "is_null: {row:?}");
    assert_eq!(eval_z3_bool(&actual.is_true()), expected == TriBool::True, "is_true: {row:?}");
    assert_eq!(eval_z3_bool(&actual.is_false()), expected == TriBool::False, "is_false: {row:?}");
    if expected != TriBool::Unknown {
        assert_eq!(eval_z3_bool(&actual.val), expected == TriBool::True, "val: {row:?}");
    }
}

pub(crate) fn with_empty_extractor<R>(check: impl FnOnce(&mut Extractor<'_>) -> R) -> R {
    check(&mut Extractor::new(&empty_model(), &TextDomain::from_plans([])))
}
