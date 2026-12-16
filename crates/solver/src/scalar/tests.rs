use std::collections::BTreeSet;
use std::fmt::Debug;

use sqlws_ir::{
    BinaryOp, ColumnName, ColumnRef, Date, IrError, Literal, OutputColumn, OutputSchema,
    RelationalExpression, ScalarExpression, SqlType, TableName, Timestamp, UnaryOp,
    expression_type,
};
use z3::ast::{Bool, Int};

use crate::error::{Result, SolverError};
use crate::sym::{SymInt, SymVal};
use crate::test_support::TriBool::{False, True, Unknown};
use crate::test_support::{
    ALL_SQL_TYPES, TriBool, assert_invariant_err, assert_numeric_eq, assert_sym_bool, assert_unsat,
    civil_date, civil_timestamp, col_meta, date_val, eval_z3_bool, eval_z3_int, mk_bool, mk_int,
    numeric, numeric_val, opaque_val, text_val, timestamp_val, timestamptz_val,
};
use crate::text_domain::TextDomain;

struct Env {
    schema: OutputSchema,
    vals: Vec<SymVal>,
    domain: TextDomain,
}

impl Env {
    fn new(domain: TextDomain, schema: Vec<OutputColumn>, vals: Vec<SymVal>) -> Self {
        Self { schema: OutputSchema::with_scopes(schema, BTreeSet::new()), vals, domain }
    }

    fn eval(&self, expr: &ScalarExpression) -> Result<Option<SymVal>> {
        super::eval_scalar(expr, &self.schema, &self.vals, &self.domain)
    }

    fn predicate(&self, expr: &ScalarExpression) -> Result<Bool> {
        super::eval_predicate(expr, &self.schema, &self.vals, &self.domain)
    }

    fn type_of(&self, expr: &ScalarExpression) -> std::result::Result<Option<SqlType>, IrError> {
        expression_type(&self.schema, expr).map(|ty| ty.map(|ty| ty.sql))
    }

    fn assert_truth(&self, expr: &ScalarExpression, expected: TriBool) {
        let Ok(Some(SymVal::Bool(value))) = self.eval(expr) else {
            panic!("{expr:?} must evaluate to a bool");
        };
        assert_eq!(self.type_of(expr), Ok(Some(SqlType::Bool)), "{expr:?}");
        assert_sym_bool(&value, expected, expr);
        self.assert_filter(expr, expected == True);
    }

    fn assert_filter(&self, expr: &ScalarExpression, keeps_row: bool) {
        let predicate = self.predicate(expr).expect("predicate evaluates");
        assert_eq!(eval_z3_bool(&predicate), keeps_row, "WHERE {expr:?}");
    }

    fn assert_int(&self, expr: &ScalarExpression, expected: Option<i64>) {
        assert_eq!(self.type_of(expr), Ok(Some(SqlType::Int)), "{expr:?}");
        let Ok(Some(SymVal::Int(value))) = self.eval(expr) else {
            panic!("{expr:?} must evaluate to an int");
        };
        assert_int_cell(&value, expected, expr);
    }

    fn assert_numeric(&self, expr: &ScalarExpression, expected: Option<&str>) {
        assert_eq!(self.type_of(expr), Ok(Some(SqlType::Numeric)), "{expr:?}");
        let Ok(Some(SymVal::Numeric(value))) = self.eval(expr) else {
            panic!("{expr:?} must evaluate to a numeric");
        };
        assert_eq!(eval_z3_bool(&value.is_null), expected.is_none(), "{expr:?}");
        if let Some(text) = expected {
            assert_numeric_eq(&value.val, text);
        }
    }
}

fn assert_int_cell(value: &SymInt, expected: Option<i64>, row: &dyn Debug) {
    assert_eq!(eval_z3_bool(&value.is_null), expected.is_none(), "{row:?}");
    if let Some(expected) = expected {
        assert_eq!(eval_z3_int(&value.val), expected, "{row:?}");
    }
}

fn text_domain_with(literals: &[&str]) -> TextDomain {
    let scan = RelationalExpression::Scan { table: TableName::public("t"), alias: None };
    let predicate = literals.iter().fold(lit_bool(true), |all, text| {
        bin(BinaryOp::And, all, bin(BinaryOp::Eq, col("s"), lit_text(text)))
    });
    TextDomain::from_plan(&RelationalExpression::Filter { input: Box::new(scan), predicate })
}

/// One row with a column of every type. The int, bool and text NULLs carry the payload of a
/// non-NULL neighbour, so comparing a NULL by its payload would be caught, and `text_id_7`
/// shares its raw id with `token`.
fn sample_row() -> Env {
    let domain = text_domain_with(&["alpha", "beta", "2026-11-01"]);
    let alpha = domain.id_for_literal("alpha").expect("alpha must be interned");
    let columns = [
        ("five", SymVal::Int(mk_int(false, 5))),
        ("null_int", SymVal::Int(mk_int(true, 5))),
        ("yes", SymVal::Bool(mk_bool(false, true))),
        ("no", SymVal::Bool(mk_bool(false, false))),
        ("null_false", SymVal::Bool(mk_bool(true, false))),
        ("null_true", SymVal::Bool(mk_bool(true, true))),
        ("alpha", SymVal::Text(mk_int(false, alpha))),
        ("null_text", SymVal::Text(mk_int(true, alpha))),
        ("text_id_7", text_val(Some(7))),
        ("amount", numeric_val(Some("1.5"))),
        ("d", date_val(None)),
        ("ts", timestamp_val(None)),
        ("tz", timestamptz_val(None)),
        ("token", opaque_val(Some(7))),
        ("same_token", opaque_val(Some(7))),
        ("other_token", opaque_val(Some(8))),
        ("null_token", opaque_val(None)),
    ];
    let schema = columns.iter().map(|(name, val)| col_meta(None, name, val.sql_type())).collect();
    Env::new(domain, schema, columns.into_iter().map(|(_, val)| val).collect())
}

fn lit_null() -> ScalarExpression {
    ScalarExpression::Literal(Literal::Null)
}

fn lit_typed_null(ty: SqlType) -> ScalarExpression {
    ScalarExpression::Literal(Literal::TypedNull(ty))
}

fn lit_int(value: i64) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Int(value))
}

fn lit_bool(value: bool) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Bool(value))
}

fn lit_text(value: &str) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Text(value.to_owned()))
}

fn lit_numeric(text: &str) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Numeric(numeric(text)))
}

fn lit(literal: Literal) -> ScalarExpression {
    ScalarExpression::Literal(literal)
}

fn col(name: &str) -> ScalarExpression {
    ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new(name)))
}

fn qcol(table: &str, name: &str) -> ScalarExpression {
    ScalarExpression::Column(ColumnRef::qualified(TableName::public(table), ColumnName::new(name)))
}

fn un(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Unary { op, expr: Box::new(expr) }
}

fn bin(op: BinaryOp, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
}

#[test]
fn kleene_and_or_not_treat_untyped_and_typed_nulls_as_unknown() {
    let env = sample_row();
    let null_bool = || lit_typed_null(SqlType::Bool);
    for (expr, expected) in [
        (lit_bool(true), True),
        (lit_bool(false), False),
        (col("yes"), True),
        (col("no"), False),
        (col("null_false"), Unknown),
        (col("null_true"), Unknown),
        (null_bool(), Unknown),
        (bin(BinaryOp::And, lit_bool(true), lit_null()), Unknown),
        (bin(BinaryOp::And, lit_null(), lit_bool(true)), Unknown),
        (bin(BinaryOp::And, lit_bool(false), lit_null()), False),
        (bin(BinaryOp::And, lit_null(), lit_bool(false)), False),
        (bin(BinaryOp::And, lit_null(), lit_null()), Unknown),
        (bin(BinaryOp::Or, lit_bool(true), lit_null()), True),
        (bin(BinaryOp::Or, lit_null(), lit_bool(true)), True),
        (bin(BinaryOp::Or, lit_bool(false), lit_null()), Unknown),
        (bin(BinaryOp::Or, lit_null(), lit_bool(false)), Unknown),
        (bin(BinaryOp::Or, lit_null(), lit_null()), Unknown),
        (un(UnaryOp::Not, lit_bool(true)), False),
        (un(UnaryOp::Not, lit_bool(false)), True),
        (un(UnaryOp::Not, lit_null()), Unknown),
        (un(UnaryOp::Not, col("null_false")), Unknown),
        (un(UnaryOp::Not, col("null_true")), Unknown),
        (bin(BinaryOp::And, lit_bool(true), null_bool()), Unknown),
        (bin(BinaryOp::And, null_bool(), lit_bool(false)), False),
        (bin(BinaryOp::And, null_bool(), null_bool()), Unknown),
        (bin(BinaryOp::And, null_bool(), lit_null()), Unknown),
        (bin(BinaryOp::Or, null_bool(), lit_bool(true)), True),
        (bin(BinaryOp::Or, lit_bool(false), null_bool()), Unknown),
        (bin(BinaryOp::Or, null_bool(), null_bool()), Unknown),
        (bin(BinaryOp::Or, lit_null(), null_bool()), Unknown),
        (un(UnaryOp::Not, null_bool()), Unknown),
    ] {
        env.assert_truth(&expr, expected);
    }
    env.assert_filter(&lit_null(), false);
}

#[test]
fn equality_and_ordering_compare_values_and_opaque_ids_and_are_unknown_with_a_null_operand() {
    let env = sample_row();
    for (expr, expected) in [
        (bin(BinaryOp::Eq, lit_int(5), lit_int(5)), True),
        (bin(BinaryOp::Eq, lit_int(5), lit_int(6)), False),
        (bin(BinaryOp::Neq, lit_int(5), lit_int(5)), False),
        (bin(BinaryOp::Neq, lit_int(5), lit_int(6)), True),
        (bin(BinaryOp::Eq, col("five"), lit_int(5)), True),
        (bin(BinaryOp::Eq, lit_bool(true), lit_bool(true)), True),
        (bin(BinaryOp::Neq, lit_bool(true), lit_bool(false)), True),
        (bin(BinaryOp::Eq, col("yes"), lit_bool(true)), True),
        (bin(BinaryOp::Eq, lit_text("alpha"), lit_text("alpha")), True),
        (bin(BinaryOp::Eq, lit_text("alpha"), lit_text("beta")), False),
        (bin(BinaryOp::Neq, col("alpha"), lit_text("beta")), True),
        (bin(BinaryOp::Eq, lit_null(), lit_null()), Unknown),
        (bin(BinaryOp::Neq, lit_null(), lit_int(5)), Unknown),
        (bin(BinaryOp::Eq, lit_int(5), lit_null()), Unknown),
        (bin(BinaryOp::Eq, col("null_int"), lit_int(5)), Unknown),
        (bin(BinaryOp::Neq, col("null_true"), lit_bool(true)), Unknown),
        (bin(BinaryOp::Eq, col("null_text"), lit_text("alpha")), Unknown),
        (bin(BinaryOp::Lt, lit_int(3), lit_int(5)), True),
        (bin(BinaryOp::Lt, lit_int(5), lit_int(5)), False),
        (bin(BinaryOp::Lte, lit_int(5), lit_int(5)), True),
        (bin(BinaryOp::Gt, lit_int(5), lit_int(3)), True),
        (bin(BinaryOp::Gte, lit_int(3), lit_int(5)), False),
        (bin(BinaryOp::Lt, col("null_int"), lit_int(5)), Unknown),
        (bin(BinaryOp::Lte, lit_int(5), lit_null()), Unknown),
        (bin(BinaryOp::Gt, lit_null(), lit_null()), Unknown),
        (bin(BinaryOp::Gte, lit_null(), lit_int(5)), Unknown),
        (bin(BinaryOp::Eq, col("token"), col("same_token")), True),
        (bin(BinaryOp::Eq, col("token"), col("other_token")), False),
        (bin(BinaryOp::Neq, col("token"), col("other_token")), True),
        (bin(BinaryOp::Neq, col("same_token"), col("token")), False),
        (bin(BinaryOp::Eq, col("token"), col("null_token")), Unknown),
        (bin(BinaryOp::Neq, col("null_token"), col("null_token")), Unknown),
        (bin(BinaryOp::Eq, col("token"), lit_null()), Unknown),
        (bin(BinaryOp::Neq, lit_typed_null(SqlType::Opaque), col("other_token")), Unknown),
        (un(UnaryOp::IsNull, col("null_token")), True),
        (un(UnaryOp::IsNotNull, col("null_token")), False),
        (un(UnaryOp::IsNotNull, col("token")), True),
    ] {
        env.assert_truth(&expr, expected);
    }
}

#[test]
fn typed_nulls_keep_their_type_and_is_null_is_two_valued_for_every_operand() {
    let env = sample_row();
    for ty in ALL_SQL_TYPES {
        let null = lit_typed_null(ty);
        assert_eq!(env.type_of(&null), Ok(Some(ty)));
        let Ok(Some(value)) = env.eval(&null) else { panic!("NULL::{ty} must keep its type") };
        assert_eq!(value.sql_type(), ty);
        assert!(eval_z3_bool(value.is_null()), "NULL::{ty} must be NULL");
    }
    assert_eq!(env.type_of(&lit_null()), Ok(None));
    assert!(env.eval(&lit_null()).expect("untyped NULL evaluates").is_none());
    let operands = [
        (col("five"), true),
        (col("null_int"), false),
        (col("no"), true),
        (col("null_true"), false),
        (col("alpha"), true),
        (col("null_text"), false),
        (lit_int(0), true),
        (lit_bool(true), true),
        (lit_text("alpha"), true),
        (lit_null(), false),
    ];
    let typed_nulls = ALL_SQL_TYPES.map(|ty| (lit_typed_null(ty), false));
    for (operand, present) in operands.into_iter().chain(typed_nulls) {
        env.assert_truth(&un(UnaryOp::IsNull, operand.clone()), TriBool::from(!present));
        env.assert_truth(&un(UnaryOp::IsNotNull, operand), TriBool::from(present));
    }
}

#[test]
fn columns_resolve_by_qualified_or_bare_name_and_symbolic_equality_excludes_nulls() {
    let domain = text_domain_with(&["hello"]);
    let hello = domain.id_for_literal("hello").expect("hello must be interned");
    let x = SymInt { is_null: Bool::new_const("x_null"), val: Int::new_const("x_val") };
    let y = SymInt { is_null: Bool::new_const("y_null"), val: Int::new_const("y_val") };
    let schema = vec![
        col_meta(Some("orders"), "amount", SqlType::Int),
        col_meta(Some("orders"), "paid", SqlType::Bool),
        col_meta(Some("orders"), "label", SqlType::Text),
        col_meta(None, "x", SqlType::Int),
        col_meta(None, "y", SqlType::Int),
    ];
    let vals = vec![
        SymVal::Int(mk_int(false, 25)),
        SymVal::Bool(mk_bool(false, true)),
        SymVal::Text(mk_int(false, hello)),
        SymVal::Int(x.clone()),
        SymVal::Int(y.clone()),
    ];
    let env = Env::new(domain, schema, vals);

    env.assert_int(&qcol("orders", "amount"), Some(25));
    env.assert_truth(&col("paid"), True);
    let Ok(Some(SymVal::Text(label))) = env.eval(&col("label")) else { panic!("label is text") };
    assert_int_cell(&label, Some(hello), &"label");
    for expr in [col("missing"), qcol("other", "amount")] {
        let unresolved = env.eval(&expr);
        assert!(matches!(unresolved, Err(SolverError::Ir(IrError::UnknownColumn(_)))), "{expr:?}");
    }
    let x_eq_y = env.predicate(&bin(BinaryOp::Eq, col("x"), col("y"))).expect("x = y predicate");
    assert_unsat(&[&x_eq_y, &Bool::or(&[&x.is_null, &y.is_null])]);
}

fn temporal_ladders() -> [(SqlType, [ScalarExpression; 5]); 3] {
    let dates = [Date::NEG_INFINITY, Date::MIN, civil_date(2026, 11, 1), Date::MAX, Date::INFINITY];
    let instants = [
        Timestamp::NEG_INFINITY,
        Timestamp::MIN,
        civil_timestamp(2026, 11, 1, 12),
        Timestamp::MAX,
        Timestamp::INFINITY,
    ];
    [
        (SqlType::Date, dates.map(Literal::Date).map(lit)),
        (SqlType::Timestamp, instants.map(Literal::Timestamp).map(lit)),
        (SqlType::TimestampTz, instants.map(Literal::TimestampTz).map(lit)),
    ]
}

fn assert_ladder_is_strictly_increasing(env: &Env, ladder: &[ScalarExpression]) {
    for (i, lhs) in ladder.iter().enumerate() {
        for (j, rhs) in ladder.iter().enumerate() {
            for (op, expected) in [
                (BinaryOp::Lt, i < j),
                (BinaryOp::Lte, i <= j),
                (BinaryOp::Gt, i > j),
                (BinaryOp::Gte, i >= j),
            ] {
                env.assert_filter(&bin(op, lhs.clone(), rhs.clone()), expected);
            }
        }
    }
}

#[test]
fn temporal_ordering_places_infinities_around_every_finite_value() {
    let env = sample_row();
    for (ty, ladder) in temporal_ladders() {
        assert_eq!(env.type_of(&ladder[2]), Ok(Some(ty)));
        assert_ladder_is_strictly_increasing(&env, &ladder);
    }
}

#[test]
fn temporal_comparisons_with_null_operands_are_unknown() {
    let env = sample_row();
    for ((_, ladder), column) in temporal_ladders().into_iter().zip(["d", "ts", "tz"]) {
        for value in ladder {
            for op in [BinaryOp::Lt, BinaryOp::Gte, BinaryOp::Eq, BinaryOp::Neq] {
                env.assert_truth(&bin(op, col(column), value.clone()), Unknown);
                env.assert_truth(&bin(op, value.clone(), lit_null()), Unknown);
            }
        }
        env.assert_truth(&un(UnaryOp::IsNull, col(column)), True);
    }
}

fn non_null_literal(ty: SqlType) -> Option<ScalarExpression> {
    match ty {
        SqlType::Int => Some(lit_int(1)),
        SqlType::Bool => Some(lit_bool(true)),
        SqlType::Text => Some(lit_text("alpha")),
        SqlType::Date => Some(lit(Literal::Date(civil_date(2026, 11, 1)))),
        SqlType::Timestamp => Some(lit(Literal::Timestamp(civil_timestamp(2026, 11, 1, 12)))),
        SqlType::TimestampTz => Some(lit(Literal::TimestampTz(Timestamp::INFINITY))),
        SqlType::Numeric => Some(lit_numeric("1.5")),
        SqlType::Opaque => None,
    }
}

fn other_type(ty: SqlType) -> SqlType {
    match ty {
        SqlType::Int | SqlType::Numeric | SqlType::Opaque => SqlType::Text,
        SqlType::Bool
        | SqlType::Text
        | SqlType::Date
        | SqlType::Timestamp
        | SqlType::TimestampTz => SqlType::Int,
    }
}

fn comparisons_against(lhs: &ScalarExpression, rhs: &ScalarExpression) -> Vec<ScalarExpression> {
    [BinaryOp::Eq, BinaryOp::Neq, BinaryOp::Lt, BinaryOp::Lte, BinaryOp::Gt, BinaryOp::Gte]
        .into_iter()
        .flat_map(|op| [bin(op, lhs.clone(), rhs.clone()), bin(op, rhs.clone(), lhs.clone())])
        .collect()
}

fn typed_null_comparisons(ty: SqlType) -> Vec<ScalarExpression> {
    let null = lit_typed_null(ty);
    let mut exprs = non_null_literal(ty)
        .map(|literal| comparisons_against(&null, &literal))
        .unwrap_or_default();
    exprs.extend(comparisons_against(&null, &null));
    exprs.extend(comparisons_against(&null, &lit_null()));
    exprs.retain(|expr| ty.is_orderable() || is_equality(expr));
    exprs
}

fn is_equality(expr: &ScalarExpression) -> bool {
    matches!(expr, ScalarExpression::Binary { op: BinaryOp::Eq | BinaryOp::Neq, .. })
}

#[test]
fn comparisons_with_typed_nulls_of_every_type_are_unknown() {
    let env = sample_row();
    for ty in ALL_SQL_TYPES {
        for expr in typed_null_comparisons(ty) {
            env.assert_truth(&expr, Unknown);
        }
    }
}

#[test]
fn arithmetic_stays_int_or_promotes_to_numeric_follows_postgresql_and_propagates_nulls() {
    let env = sample_row();
    let null_int = || lit_typed_null(SqlType::Int);
    for (expr, expected) in [
        (bin(BinaryOp::Add, lit_int(3), lit_int(4)), Some(7)),
        (bin(BinaryOp::Add, lit_int(-5), lit_int(2)), Some(-3)),
        (bin(BinaryOp::Sub, lit_int(3), lit_int(10)), Some(-7)),
        (un(UnaryOp::Neg, lit_int(7)), Some(-7)),
        (un(UnaryOp::Neg, lit_int(-7)), Some(7)),
        (bin(BinaryOp::Add, col("null_int"), lit_int(1)), None),
        (bin(BinaryOp::Sub, lit_null(), lit_int(1)), None),
        (un(UnaryOp::Neg, col("null_int")), None),
        (un(UnaryOp::Neg, lit_null()), None),
        (bin(BinaryOp::Add, null_int(), lit_int(1)), None),
        (bin(BinaryOp::Sub, lit_int(1), null_int()), None),
        (bin(BinaryOp::Add, null_int(), null_int()), None),
        (bin(BinaryOp::Sub, null_int(), lit_null()), None),
        (un(UnaryOp::Neg, null_int()), None),
    ] {
        env.assert_int(&expr, expected);
    }
    for (expr, expected) in [
        (bin(BinaryOp::Add, lit_numeric("1.5"), lit_int(2)), Some("3.5")),
        (bin(BinaryOp::Sub, lit_int(2), lit_numeric("0.5")), Some("1.5")),
        (bin(BinaryOp::Sub, lit_numeric("5"), lit_numeric("7.5")), Some("-2.5")),
        (bin(BinaryOp::Add, lit_numeric("Infinity"), lit_numeric("-Infinity")), Some("NaN")),
        (bin(BinaryOp::Sub, lit_int(1), lit_numeric("Infinity")), Some("-Infinity")),
        (bin(BinaryOp::Add, lit_numeric("NaN"), lit_int(1)), Some("NaN")),
        (un(UnaryOp::Neg, lit_numeric("-Infinity")), Some("Infinity")),
        (un(UnaryOp::Neg, lit_numeric("0.001")), Some("-0.001")),
        (un(UnaryOp::Neg, un(UnaryOp::Neg, lit_numeric("NaN"))), Some("NaN")),
        (bin(BinaryOp::Add, lit_null(), lit_numeric("1.5")), None),
        (bin(BinaryOp::Sub, lit_numeric("1.5"), lit_null()), None),
        (bin(BinaryOp::Add, lit_typed_null(SqlType::Int), lit_numeric("NaN")), None),
        (bin(BinaryOp::Sub, lit_int(1), lit_typed_null(SqlType::Numeric)), None),
        (un(UnaryOp::Neg, lit_typed_null(SqlType::Numeric)), None),
    ] {
        env.assert_numeric(&expr, expected);
    }
    for (expr, expected) in [
        (un(UnaryOp::Neg, col("amount")), SqlType::Numeric),
        (un(UnaryOp::Neg, col("five")), SqlType::Int),
        (un(UnaryOp::Neg, lit_null()), SqlType::Int),
        (bin(BinaryOp::Add, col("five"), col("amount")), SqlType::Numeric),
        (bin(BinaryOp::Sub, lit_null(), col("amount")), SqlType::Numeric),
        (bin(BinaryOp::Sub, col("five"), lit_int(1)), SqlType::Int),
        (bin(BinaryOp::Add, un(UnaryOp::Neg, col("amount")), lit_int(1)), SqlType::Numeric),
    ] {
        assert_eq!(env.type_of(&expr), Ok(Some(expected)), "{expr:?}");
    }
}

#[test]
fn numeric_comparisons_order_minus_infinity_finite_infinity_nan() {
    let env = sample_row();
    for (op, left, right, expected) in [
        (BinaryOp::Gt, lit_int(3), lit_numeric("2.5"), True),
        (BinaryOp::Eq, lit_numeric("1.0"), lit_int(1), True),
        (BinaryOp::Eq, lit_numeric("NaN"), lit_numeric("NaN"), True),
        (BinaryOp::Neq, lit_numeric("Infinity"), lit_numeric("Infinity"), False),
        (BinaryOp::Eq, lit_numeric("0"), lit_numeric("NaN"), False),
        (BinaryOp::Gt, lit_numeric("NaN"), lit_numeric("Infinity"), True),
        (BinaryOp::Lte, lit_numeric("NaN"), lit_numeric("NaN"), True),
        (BinaryOp::Lt, lit_numeric("NaN"), lit_numeric("NaN"), False),
        (BinaryOp::Lt, lit_numeric("-Infinity"), lit_numeric("-1000000"), True),
        (BinaryOp::Gte, lit_numeric("Infinity"), lit_int(i64::MAX), True),
        (BinaryOp::Lte, lit_numeric("2.5"), lit_numeric("2.50"), True),
        (BinaryOp::Lt, lit_numeric("-2.5"), lit_numeric("-2.4"), True),
        (BinaryOp::Gt, lit_numeric("-Infinity"), lit_numeric("-Infinity"), False),
        (BinaryOp::Lt, lit_null(), lit_numeric("1.5"), Unknown),
        (BinaryOp::Eq, lit_numeric("NaN"), lit_null(), Unknown),
        (BinaryOp::Gte, lit_typed_null(SqlType::Numeric), lit_int(1), Unknown),
    ] {
        env.assert_truth(&bin(op, left, right), expected);
    }
}

fn uninterned_text_operator_and_temporal_mismatches() -> Vec<ScalarExpression> {
    let date = lit(Literal::Date(civil_date(2026, 11, 1)));
    let timestamp = lit(Literal::Timestamp(civil_timestamp(2026, 11, 1, 0)));
    let timestamptz = lit(Literal::TimestampTz(civil_timestamp(2026, 11, 1, 0)));
    vec![
        lit_text("gamma"),
        bin(BinaryOp::Eq, lit_text("gamma"), lit_text("alpha")),
        bin(BinaryOp::Eq, lit_int(1), lit_bool(true)),
        bin(BinaryOp::Add, lit_null(), lit_bool(true)),
        bin(BinaryOp::Lt, lit_text("alpha"), lit_null()),
        bin(BinaryOp::And, lit_null(), lit_int(5)),
        un(UnaryOp::Neg, lit_bool(true)),
        un(UnaryOp::Not, lit_int(5)),
        bin(BinaryOp::Add, date.clone(), lit_int(1)),
        bin(BinaryOp::Sub, timestamp.clone(), timestamp.clone()),
        un(UnaryOp::Neg, timestamptz.clone()),
        bin(BinaryOp::Lt, date.clone(), timestamp.clone()),
        bin(BinaryOp::Gte, timestamp.clone(), timestamptz.clone()),
        bin(BinaryOp::Gt, timestamptz.clone(), date.clone()),
        bin(BinaryOp::Lte, date.clone(), lit_int(0)),
        bin(BinaryOp::Lt, lit_text("2026-11-01"), date.clone()),
        bin(BinaryOp::Eq, date, timestamp.clone()),
        bin(BinaryOp::Neq, timestamp, timestamptz),
    ]
}

fn typed_null_mismatches() -> Vec<ScalarExpression> {
    let other_typed = ALL_SQL_TYPES.into_iter().flat_map(|ty| {
        let other = non_null_literal(other_type(ty)).expect("other types have literals");
        [
            bin(BinaryOp::Eq, lit_typed_null(ty), other.clone()),
            bin(BinaryOp::Neq, other, lit_typed_null(ty)),
        ]
    });
    let null = lit_typed_null;
    other_typed
        .chain([
            bin(BinaryOp::Lt, null(SqlType::Text), lit_text("alpha")),
            bin(BinaryOp::Gte, null(SqlType::Bool), lit_null()),
            bin(BinaryOp::Lt, null(SqlType::Date), null(SqlType::Timestamp)),
            bin(BinaryOp::Add, null(SqlType::Date), lit_int(1)),
            un(UnaryOp::Neg, null(SqlType::TimestampTz)),
            un(UnaryOp::Not, null(SqlType::Int)),
            bin(BinaryOp::And, null(SqlType::Text), lit_bool(true)),
        ])
        .collect()
}

fn numeric_and_opaque_mismatches() -> Vec<ScalarExpression> {
    let token = || col("token");
    vec![
        bin(BinaryOp::Eq, lit_numeric("1"), lit_text("alpha")),
        bin(BinaryOp::Lt, lit(Literal::Date(civil_date(2026, 11, 1))), lit_numeric("1")),
        bin(BinaryOp::Add, lit_numeric("1"), lit_bool(true)),
        bin(BinaryOp::Sub, lit_typed_null(SqlType::Timestamp), lit_numeric("1")),
        un(UnaryOp::Not, lit_numeric("1")),
        bin(BinaryOp::Lt, token(), col("same_token")),
        bin(BinaryOp::Gte, token(), lit_typed_null(SqlType::Opaque)),
        bin(BinaryOp::Lte, token(), lit_null()),
        bin(BinaryOp::Add, token(), col("same_token")),
        bin(BinaryOp::Sub, token(), lit_int(1)),
        bin(BinaryOp::Add, token(), lit_numeric("1")),
        un(UnaryOp::Neg, token()),
        un(UnaryOp::Not, token()),
        bin(BinaryOp::And, token(), lit_bool(true)),
        bin(BinaryOp::Eq, token(), col("text_id_7")),
        bin(BinaryOp::Neq, col("text_id_7"), token()),
        bin(BinaryOp::Eq, token(), lit_text("alpha")),
        bin(BinaryOp::Eq, token(), lit_int(7)),
        bin(BinaryOp::Eq, lit_typed_null(SqlType::Opaque), lit_typed_null(SqlType::Text)),
    ]
}

#[test]
fn uninterned_text_and_ill_typed_operands_are_internal_invariants() {
    let env = sample_row();
    let groups = [
        uninterned_text_operator_and_temporal_mismatches(),
        typed_null_mismatches(),
        numeric_and_opaque_mismatches(),
    ];
    for expr in groups.concat() {
        assert_invariant_err(&env.eval(&expr));
    }
    for predicate in [
        lit_int(1),
        col("five"),
        lit_text("alpha"),
        col("alpha"),
        col("token"),
        lit_typed_null(SqlType::Int),
    ] {
        assert_invariant_err(&env.predicate(&predicate));
    }
}
