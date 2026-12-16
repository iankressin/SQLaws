use std::cmp::Ordering;

use crate::error::Result;
use crate::test_support::TriBool::{False, True, Unknown};
use crate::test_support::*;

struct Env {
    schema: OutputSchema,
    vals: Vec<SymVal>,
    domain: TextDomain,
}

impl Env {
    fn new(domain: TextDomain, columns: Vec<(OutputColumn, SymVal)>) -> Self {
        let (schema, vals) = columns.into_iter().unzip();
        Self { schema: OutputSchema::with_scopes(schema, BTreeSet::new()), vals, domain }
    }

    fn eval(&self, expr: &Expr) -> Result<Option<SymVal>> {
        super::eval_scalar(expr, &self.schema, &self.vals, &self.domain)
    }

    fn predicate(&self, expr: &Expr) -> Result<Bool> {
        super::eval_predicate(expr, &self.schema, &self.vals, &self.domain)
    }

    fn type_of(&self, expr: &Expr) -> std::result::Result<Option<SqlType>, IrError> {
        expression_type(&self.schema, expr).map(|ty| ty.map(|ty| ty.sql))
    }

    fn value_of(&self, expr: &Expr, ty: SqlType) -> SymVal {
        assert_eq!(self.type_of(expr), Ok(Some(ty)), "{expr:?}");
        let value = self.eval(expr).expect("well-typed expressions evaluate");
        value.unwrap_or_else(|| panic!("{expr:?} must evaluate to a {ty}"))
    }

    fn assert_truth(&self, expr: &Expr, expected: TriBool) {
        assert_sym_bool(
            self.value_of(expr, SqlType::Bool).as_bool().expect("bool"),
            expected,
            expr,
        );
        self.assert_filter(expr, expected == True);
    }

    fn assert_filter(&self, expr: &Expr, keeps_row: bool) {
        let predicate = self.predicate(expr).expect("predicate evaluates");
        assert_eq!(eval_z3_bool(&predicate), keeps_row, "WHERE {expr:?}");
    }

    fn assert_value(&self, expr: &Expr, expected: &SymVal) {
        let value = self.value_of(expr, expected.sql_type());
        let same = value.is_not_distinct_from(expected).expect("same type");
        assert!(eval_z3_bool(&same), "{expr:?} must be {expected:?}");
    }
}

fn text_domain_with(literals: &[&str]) -> TextDomain {
    let predicate = literals
        .iter()
        .fold(lit_bool(true), |all, text| bin(BinaryOp::And, all, eq(col("s"), lit_text(text))));
    TextDomain::from_plan(&filter(scan("t"), predicate))
}

/// A column of every type. Int, bool and text NULLs carry a non-NULL neighbour's payload, so
/// comparing a NULL by its payload would be caught; `text_id_7` shares `token`'s raw id.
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
    let column = |(name, val): (&str, SymVal)| (col_meta(None, name, val.sql_type()), val);
    Env::new(domain, columns.map(column).into())
}

#[test]
fn kleene_and_or_not_treat_untyped_and_typed_nulls_as_unknown() {
    let env = sample_row();
    let typed_null = lit_typed_null(SqlType::Bool);
    let literals = [(lit_bool(true), True), (lit_bool(false), False), (typed_null, Unknown)];
    let columns = [("yes", True), ("no", False), ("null_false", Unknown), ("null_true", Unknown)]
        .map(|(name, truth)| (col(name), truth));
    let bools = [literals.as_slice(), &columns].concat();
    for (operand, truth) in &bools {
        env.assert_truth(operand, *truth);
    }
    env.assert_filter(&lit_null(), false);
    let operands = [bools.as_slice(), &[(lit_null(), Unknown)]].concat();
    for (lhs, lhs_truth) in operands.iter().cloned() {
        env.assert_truth(&un(UnaryOp::Not, lhs.clone()), lhs_truth.kleene_not());
        for (rhs, rhs_truth) in operands.iter().cloned() {
            let and = bin(BinaryOp::And, lhs.clone(), rhs.clone());
            env.assert_truth(&and, lhs_truth.min(rhs_truth));
            env.assert_truth(&bin(BinaryOp::Or, lhs.clone(), rhs), lhs_truth.max(rhs_truth));
        }
    }
}

type OrderingTest = fn(Ordering) -> bool;

const COMPARISONS: [(BinaryOp, OrderingTest); 6] = [
    (BinaryOp::Eq, Ordering::is_eq),
    (BinaryOp::Neq, Ordering::is_ne),
    (BinaryOp::Lt, Ordering::is_lt),
    (BinaryOp::Lte, Ordering::is_le),
    (BinaryOp::Gt, Ordering::is_gt),
    (BinaryOp::Gte, Ordering::is_ge),
];

/// Per type: classes of equal non-NULL operands in ascending order, each led by an operand of
/// that type, and the NULL columns of that type.
fn comparable_operands() -> [(SqlType, Vec<Vec<Expr>>, Vec<Expr>); 8] {
    let dates = [Date::NEG_INFINITY, Date::MIN, civil_date(2026, 11, 1), Date::MAX, Date::INFINITY];
    let instants = [
        Timestamp::NEG_INFINITY,
        Timestamp::MIN,
        civil_timestamp(2026, 11, 1, 12),
        Timestamp::MAX,
        Timestamp::INFINITY,
    ];
    let ladder = |values: [Literal; 5]| values.map(|value| vec![lit(value)]).to_vec();
    let numerics = vec![
        vec![lit_numeric("-Infinity")],
        vec![lit_numeric("-1000000")],
        vec![lit_numeric("-2.5")],
        vec![lit_numeric("-2.4")],
        vec![lit_numeric("0")],
        vec![lit_numeric("1.0"), lit_int(1)],
        vec![lit_numeric("1.5"), col("amount")],
        vec![lit_numeric("2.5"), lit_numeric("2.50")],
        vec![lit_numeric("3"), lit_int(3)],
        vec![lit_numeric("9223372036854775807"), lit_int(i64::MAX)],
        vec![lit_numeric("Infinity")],
        vec![lit_numeric("NaN")],
    ];
    [
        (
            SqlType::Int,
            vec![
                vec![lit_int(0)],
                vec![lit_int(3)],
                vec![lit_int(5), col("five")],
                vec![lit_int(6)],
            ],
            vec![col("null_int")],
        ),
        (
            SqlType::Bool,
            vec![vec![lit_bool(false), col("no")], vec![lit_bool(true), col("yes")]],
            vec![col("null_false"), col("null_true")],
        ),
        (
            SqlType::Text,
            vec![vec![lit_text("alpha"), col("alpha")], vec![lit_text("beta")]],
            vec![col("null_text")],
        ),
        (
            SqlType::Opaque,
            vec![vec![col("token"), col("same_token")], vec![col("other_token")]],
            vec![col("null_token")],
        ),
        (SqlType::Date, ladder(dates.map(Literal::Date)), vec![col("d")]),
        (SqlType::Timestamp, ladder(instants.map(Literal::Timestamp)), vec![col("ts")]),
        (SqlType::TimestampTz, ladder(instants.map(Literal::TimestampTz)), vec![col("tz")]),
        (SqlType::Numeric, numerics, Vec::new()),
    ]
}

/// `NULL::type` keeps its type, equal operands compare equal and the others by class order,
/// ordering comparisons only for orderable types; every comparison with a NULL is unknown.
fn assert_comparisons(env: &Env, ty: SqlType, classes: &[Vec<Expr>], null_columns: &[Expr]) {
    let comparisons = if ty.is_orderable() { &COMPARISONS[..] } else { &COMPARISONS[..2] };
    for class in classes {
        assert_eq!(env.type_of(&class[0]), Ok(Some(ty)), "{class:?}");
    }
    let ranked: Vec<(usize, &Expr)> = (0..)
        .zip(classes)
        .flat_map(|(rank, class)| class.iter().map(move |operand| (rank, operand)))
        .collect();
    for &(lhs_rank, lhs) in &ranked {
        env.assert_truth(&un(UnaryOp::IsNull, lhs.clone()), False);
        env.assert_truth(&un(UnaryOp::IsNotNull, lhs.clone()), True);
        for &(rhs_rank, rhs) in &ranked {
            for (op, holds) in comparisons {
                let expected = TriBool::from(holds(lhs_rank.cmp(&rhs_rank)));
                env.assert_truth(&bin(*op, lhs.clone(), rhs.clone()), expected);
            }
        }
    }
    let typed_null = lit_typed_null(ty);
    assert_same_val(&env.value_of(&typed_null, ty), &SymVal::null_of_type(ty));
    let nulls = [[lit_null(), typed_null].as_slice(), null_columns].concat();
    for null in &nulls {
        env.assert_truth(&un(UnaryOp::IsNull, null.clone()), True);
        env.assert_truth(&un(UnaryOp::IsNotNull, null.clone()), False);
        for operand in ranked.iter().map(|&(_, operand)| operand).chain(&nulls) {
            for (op, _) in comparisons {
                env.assert_truth(&bin(*op, null.clone(), operand.clone()), Unknown);
                env.assert_truth(&bin(*op, operand.clone(), null.clone()), Unknown);
            }
        }
    }
}

#[test]
fn comparisons_order_equal_operands_and_nulls_are_unknown_and_typed_nulls_keep_their_type() {
    let env = sample_row();
    for (ty, classes, null_columns) in comparable_operands() {
        assert_comparisons(&env, ty, &classes, &null_columns);
    }
    assert_eq!(env.type_of(&lit_null()), Ok(None));
    assert!(env.eval(&lit_null()).expect("untyped NULL evaluates").is_none());
}

#[test]
fn columns_resolve_by_qualified_or_bare_name_and_symbolic_equality_excludes_nulls() {
    let domain = text_domain_with(&["hello"]);
    let hello = domain.id_for_literal("hello").expect("hello must be interned");
    let x = SymInt { is_null: Bool::new_const("x_null"), val: Int::new_const("x_val") };
    let y = SymInt { is_null: Bool::new_const("y_null"), val: Int::new_const("y_val") };
    let columns = vec![
        (col_meta(Some("orders"), "amount", SqlType::Int), SymVal::Int(mk_int(false, 25))),
        (col_meta(Some("orders"), "paid", SqlType::Bool), SymVal::Bool(mk_bool(false, true))),
        (col_meta(Some("orders"), "label", SqlType::Text), SymVal::Text(mk_int(false, hello))),
        (col_meta(None, "x", SqlType::Int), SymVal::Int(x.clone())),
        (col_meta(None, "y", SqlType::Int), SymVal::Int(y.clone())),
    ];
    let env = Env::new(domain, columns);
    env.assert_value(&qcol("orders", "amount"), &int_val(Some(25)));
    env.assert_truth(&col("paid"), True);
    env.assert_value(&col("label"), &text_val(Some(hello)));
    for expr in [col("missing"), qcol("other", "amount")] {
        let unresolved = env.eval(&expr);
        assert!(matches!(unresolved, Err(SolverError::Ir(IrError::UnknownColumn(_)))), "{expr:?}");
    }
    let x_eq_y = env.predicate(&bin(BinaryOp::Eq, col("x"), col("y"))).expect("x = y predicate");
    assert_unsat(&[&x_eq_y, &Bool::or(&[&x.is_null, &y.is_null])]);
}

#[test]
fn arithmetic_stays_int_or_promotes_to_numeric_follows_postgresql_and_propagates_nulls() {
    let env = sample_row();
    let null_int = || lit_typed_null(SqlType::Int);
    for (expr, expected) in [
        (bin(BinaryOp::Add, lit_int(3), lit_int(4)), Some(7)),
        (bin(BinaryOp::Add, lit_int(-5), lit_int(2)), Some(-3)),
        (bin(BinaryOp::Sub, lit_int(3), lit_int(10)), Some(-7)),
        (bin(BinaryOp::Sub, col("five"), lit_int(1)), Some(4)),
        (un(UnaryOp::Neg, lit_int(7)), Some(-7)),
        (un(UnaryOp::Neg, lit_int(-7)), Some(7)),
        (un(UnaryOp::Neg, col("five")), Some(-5)),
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
        env.assert_value(&expr, &int_val(expected));
    }
    for (expr, expected) in [
        (bin(BinaryOp::Add, lit_numeric("1.5"), lit_int(2)), Some("3.5")),
        (bin(BinaryOp::Sub, lit_int(2), lit_numeric("0.5")), Some("1.5")),
        (bin(BinaryOp::Sub, lit_numeric("5"), lit_numeric("7.5")), Some("-2.5")),
        (bin(BinaryOp::Add, col("five"), col("amount")), Some("6.5")),
        (bin(BinaryOp::Add, lit_numeric("Infinity"), lit_numeric("-Infinity")), Some("NaN")),
        (bin(BinaryOp::Sub, lit_int(1), lit_numeric("Infinity")), Some("-Infinity")),
        (bin(BinaryOp::Add, lit_numeric("NaN"), lit_int(1)), Some("NaN")),
        (un(UnaryOp::Neg, lit_numeric("-Infinity")), Some("Infinity")),
        (un(UnaryOp::Neg, lit_numeric("0.001")), Some("-0.001")),
        (un(UnaryOp::Neg, un(UnaryOp::Neg, lit_numeric("NaN"))), Some("NaN")),
        (un(UnaryOp::Neg, col("amount")), Some("-1.5")),
        (bin(BinaryOp::Add, un(UnaryOp::Neg, col("amount")), lit_int(1)), Some("-0.5")),
        (bin(BinaryOp::Add, lit_null(), lit_numeric("1.5")), None),
        (bin(BinaryOp::Sub, lit_numeric("1.5"), lit_null()), None),
        (bin(BinaryOp::Sub, lit_null(), col("amount")), None),
        (bin(BinaryOp::Add, lit_typed_null(SqlType::Int), lit_numeric("NaN")), None),
        (bin(BinaryOp::Sub, lit_int(1), lit_typed_null(SqlType::Numeric)), None),
        (un(UnaryOp::Neg, lit_typed_null(SqlType::Numeric)), None),
    ] {
        env.assert_value(&expr, &numeric_val(expected));
    }
}

fn literal_of_another_type(ty: SqlType) -> Expr {
    match ty {
        SqlType::Int | SqlType::Numeric | SqlType::Opaque => lit_text("alpha"),
        SqlType::Bool
        | SqlType::Text
        | SqlType::Date
        | SqlType::Timestamp
        | SqlType::TimestampTz => lit_int(1),
    }
}

fn uninterned_text_and_ill_typed_operands() -> Vec<Expr> {
    let date = lit(Literal::Date(civil_date(2026, 11, 1)));
    let timestamp = lit(Literal::Timestamp(civil_timestamp(2026, 11, 1, 0)));
    let timestamptz = lit(Literal::TimestampTz(civil_timestamp(2026, 11, 1, 0)));
    let token = || col("token");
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
        bin(BinaryOp::Eq, date.clone(), timestamp.clone()),
        bin(BinaryOp::Neq, timestamp, timestamptz),
        bin(BinaryOp::Eq, lit_numeric("1"), lit_text("alpha")),
        bin(BinaryOp::Lt, date, lit_numeric("1")),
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

fn typed_null_mismatches() -> Vec<Expr> {
    let other_typed = ALL_SQL_TYPES.into_iter().flat_map(|ty| {
        let other = literal_of_another_type(ty);
        [
            bin(BinaryOp::Eq, lit_typed_null(ty), other.clone()),
            bin(BinaryOp::Neq, other, lit_typed_null(ty)),
        ]
    });
    other_typed
        .chain([
            bin(BinaryOp::Lt, lit_typed_null(SqlType::Text), lit_text("alpha")),
            bin(BinaryOp::Gte, lit_typed_null(SqlType::Bool), lit_null()),
            bin(BinaryOp::Lt, lit_typed_null(SqlType::Date), lit_typed_null(SqlType::Timestamp)),
            bin(BinaryOp::Add, lit_typed_null(SqlType::Date), lit_int(1)),
            un(UnaryOp::Neg, lit_typed_null(SqlType::TimestampTz)),
            un(UnaryOp::Not, lit_typed_null(SqlType::Int)),
            bin(BinaryOp::And, lit_typed_null(SqlType::Text), lit_bool(true)),
        ])
        .collect()
}

#[test]
fn uninterned_text_and_ill_typed_operands_are_internal_invariants() {
    let env = sample_row();
    for expr in [uninterned_text_and_ill_typed_operands(), typed_null_mismatches()].concat() {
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
