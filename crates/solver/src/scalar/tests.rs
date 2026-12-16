use std::collections::BTreeSet;

use sqlws_ir::{
    BinaryOp, ColumnName, ColumnRef, Date, IrError, Literal, OutputColumn, OutputSchema,
    RelationalExpression, ScalarExpression, SqlType, TableName, TableQualifier, Timestamp, UnaryOp,
    expression_type,
};
use z3::ast::{Bool, Int};
use z3::{Config, SatResult, Solver, with_z3_config};

use crate::error::{Result, SolverError};
use crate::sym::{SymBool, SymInt, SymVal};
use crate::test_support::{
    assert_invariant_err, assert_numeric_eq, civil_date, civil_timestamp, col_meta, date_val,
    eval_z3_bool, eval_z3_int, mk_bool, mk_int, numeric, opaque_val, text_val, timestamp_val,
    timestamptz_val,
};
use crate::text_domain::TextDomain;

fn scoped(schema: &[OutputColumn], scopes: &BTreeSet<TableQualifier>) -> OutputSchema {
    OutputSchema::with_scopes(schema.to_vec(), scopes.clone())
}

fn infer_expr_type(
    expr: &ScalarExpression,
    schema: &[OutputColumn],
    scopes: &BTreeSet<TableQualifier>,
) -> std::result::Result<Option<SqlType>, IrError> {
    expression_type(&scoped(schema, scopes), expr).map(|ty| ty.map(|ty| ty.sql))
}

fn eval_scalar(
    expr: &ScalarExpression,
    schema: &[OutputColumn],
    scopes: &BTreeSet<TableQualifier>,
    vals: &[SymVal],
    domain: &TextDomain,
) -> Result<Option<SymVal>> {
    super::eval_scalar(expr, &scoped(schema, scopes), vals, domain)
}

fn eval_predicate(
    expr: &ScalarExpression,
    schema: &[OutputColumn],
    scopes: &BTreeSet<TableQualifier>,
    vals: &[SymVal],
    domain: &TextDomain,
) -> Result<Bool> {
    super::eval_predicate(expr, &scoped(schema, scopes), vals, domain)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TriBool {
    True,
    False,
    Unknown,
}

fn empty_domain() -> TextDomain {
    let plan = RelationalExpression::Scan { table: TableName::public("t"), alias: None };
    TextDomain::from_plan(&plan)
}

fn text_domain_with(literals: &[&str]) -> TextDomain {
    let mut predicate = lit_bool(true);
    for &text in literals {
        let eq = bin(BinaryOp::Eq, col_expr(None, "s"), lit_text(text));
        predicate = bin(BinaryOp::And, predicate, eq);
    }
    let plan = RelationalExpression::Filter {
        input: Box::new(RelationalExpression::Scan { table: TableName::public("t"), alias: None }),
        predicate,
    };
    TextDomain::from_plan(&plan)
}

fn lit_null() -> ScalarExpression {
    ScalarExpression::Literal(Literal::Null)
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

fn lit_date(value: Date) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Date(value))
}

fn lit_timestamp(value: Timestamp) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Timestamp(value))
}

fn lit_timestamptz(value: Timestamp) -> ScalarExpression {
    ScalarExpression::Literal(Literal::TimestampTz(value))
}

fn col_expr(qualifier: Option<&str>, name: &str) -> ScalarExpression {
    let col_ref = qualifier.map_or_else(
        || ColumnRef::unqualified(ColumnName::new(name)),
        |table| ColumnRef::qualified(TableName::public(table), ColumnName::new(name)),
    );
    ScalarExpression::Column(col_ref)
}

fn un(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Unary { op, expr: Box::new(expr) }
}

fn bin(op: BinaryOp, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
}

fn tri_from_bool(value: bool) -> TriBool {
    if value { TriBool::True } else { TriBool::False }
}

fn assert_sym_bool(actual: &SymBool, expected: TriBool) {
    assert_eq!(eval_z3_bool(&actual.is_null), expected == TriBool::Unknown);
    assert_eq!(eval_z3_bool(&actual.is_true()), expected == TriBool::True);
    assert_eq!(eval_z3_bool(&actual.is_false()), expected == TriBool::False);
    if expected != TriBool::Unknown {
        assert_eq!(eval_z3_bool(&actual.val), expected == TriBool::True);
    }
}

fn assert_scalar_bool(
    expr: &ScalarExpression,
    schema: &[OutputColumn],
    vals: &[SymVal],
    domain: &TextDomain,
    expected: TriBool,
) {
    let val = eval_scalar(expr, schema, &BTreeSet::new(), vals, domain)
        .expect("expected Ok(Some(SymVal::Bool))");
    match val {
        Some(SymVal::Bool(sym)) => assert_sym_bool(&sym, expected),
        other => panic!("expected Some(SymVal::Bool), got {other:?}"),
    }
}

fn assert_scalar_int(
    expr: &ScalarExpression,
    schema: &[OutputColumn],
    vals: &[SymVal],
    domain: &TextDomain,
    expected: Option<i64>,
) {
    let val = eval_scalar(expr, schema, &BTreeSet::new(), vals, domain)
        .expect("expected Ok(Some(SymVal::Int))");
    match val {
        Some(SymVal::Int(sym)) => {
            assert_eq!(eval_z3_bool(&sym.is_null), expected.is_none());
            if let Some(expected_val) = expected {
                assert_eq!(eval_z3_int(&sym.val), expected_val);
            }
        }
        other => panic!("expected Some(SymVal::Int), got {other:?}"),
    }
}

fn assert_scalar_text(
    expr: &ScalarExpression,
    schema: &[OutputColumn],
    vals: &[SymVal],
    domain: &TextDomain,
    expected: Option<i64>,
) {
    let val = eval_scalar(expr, schema, &BTreeSet::new(), vals, domain)
        .expect("expected Ok(Some(SymVal::Text))");
    match val {
        Some(SymVal::Text(sym)) => {
            assert_eq!(eval_z3_bool(&sym.is_null), expected.is_none());
            if let Some(expected_id) = expected {
                assert_eq!(eval_z3_int(&sym.val), expected_id);
            }
        }
        other => panic!("expected Some(SymVal::Text), got {other:?}"),
    }
}

fn assert_predicate_eq(
    expr: &ScalarExpression,
    schema: &[OutputColumn],
    vals: &[SymVal],
    domain: &TextDomain,
    expected: bool,
) {
    let pred = eval_predicate(expr, schema, &BTreeSet::new(), vals, domain)
        .expect("expected Ok predicate");
    assert_eq!(eval_z3_bool(&pred), expected);
}

#[test]
fn kleene_scalar_and_or_not_with_null_literals() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        let schema = vec![
            col_meta(None, "unk_false", SqlType::Bool),
            col_meta(None, "unk_true", SqlType::Bool),
        ];
        let vals = vec![SymVal::Bool(mk_bool(true, false)), SymVal::Bool(mk_bool(true, true))];

        let cases = [
            (bin(BinaryOp::And, lit_bool(true), lit_null()), TriBool::Unknown),
            (bin(BinaryOp::And, lit_null(), lit_bool(true)), TriBool::Unknown),
            (bin(BinaryOp::And, lit_bool(false), lit_null()), TriBool::False),
            (bin(BinaryOp::And, lit_null(), lit_bool(false)), TriBool::False),
            (bin(BinaryOp::And, lit_null(), lit_null()), TriBool::Unknown),
            (bin(BinaryOp::Or, lit_bool(true), lit_null()), TriBool::True),
            (bin(BinaryOp::Or, lit_null(), lit_bool(true)), TriBool::True),
            (bin(BinaryOp::Or, lit_bool(false), lit_null()), TriBool::Unknown),
            (bin(BinaryOp::Or, lit_null(), lit_bool(false)), TriBool::Unknown),
            (bin(BinaryOp::Or, lit_null(), lit_null()), TriBool::Unknown),
            (un(UnaryOp::Not, lit_bool(true)), TriBool::False),
            (un(UnaryOp::Not, lit_bool(false)), TriBool::True),
            (un(UnaryOp::Not, lit_null()), TriBool::Unknown),
            (un(UnaryOp::Not, col_expr(None, "unk_false")), TriBool::Unknown),
            (un(UnaryOp::Not, col_expr(None, "unk_true")), TriBool::Unknown),
        ];
        for (expr, expected) in cases {
            assert_scalar_bool(&expr, &schema, &vals, &domain, expected);
        }
    });
}

#[test]
fn eq_and_neq_across_types_and_nulls() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["alpha", "beta"]);
        let alpha_id = domain.id_for_literal("alpha").expect("alpha must be interned");
        let schema = vec![
            col_meta(None, "num", SqlType::Int),
            col_meta(None, "flag", SqlType::Bool),
            col_meta(None, "label", SqlType::Text),
            col_meta(None, "null_int", SqlType::Int),
            col_meta(None, "null_bool", SqlType::Bool),
            col_meta(None, "null_text", SqlType::Text),
        ];
        let vals = vec![
            SymVal::Int(mk_int(false, 5)),
            SymVal::Bool(mk_bool(false, true)),
            SymVal::Text(mk_int(false, alpha_id)),
            SymVal::Int(mk_int(true, 5)),
            SymVal::Bool(mk_bool(true, true)),
            SymVal::Text(mk_int(true, alpha_id)),
        ];

        let cases = [
            (bin(BinaryOp::Eq, lit_int(5), lit_int(5)), TriBool::True),
            (bin(BinaryOp::Eq, lit_int(5), lit_int(6)), TriBool::False),
            (bin(BinaryOp::Neq, lit_int(5), lit_int(5)), TriBool::False),
            (bin(BinaryOp::Neq, lit_int(5), lit_int(6)), TriBool::True),
            (bin(BinaryOp::Eq, col_expr(None, "num"), lit_int(5)), TriBool::True),
            (bin(BinaryOp::Eq, lit_bool(true), lit_bool(true)), TriBool::True),
            (bin(BinaryOp::Neq, lit_bool(true), lit_bool(false)), TriBool::True),
            (bin(BinaryOp::Eq, col_expr(None, "flag"), lit_bool(true)), TriBool::True),
            (bin(BinaryOp::Eq, lit_text("alpha"), lit_text("alpha")), TriBool::True),
            (bin(BinaryOp::Eq, lit_text("alpha"), lit_text("beta")), TriBool::False),
            (bin(BinaryOp::Neq, col_expr(None, "label"), lit_text("beta")), TriBool::True),
            (bin(BinaryOp::Eq, lit_null(), lit_null()), TriBool::Unknown),
            (bin(BinaryOp::Neq, lit_null(), lit_int(5)), TriBool::Unknown),
            (bin(BinaryOp::Eq, lit_int(5), lit_null()), TriBool::Unknown),
            (bin(BinaryOp::Eq, col_expr(None, "null_int"), lit_int(5)), TriBool::Unknown),
            (bin(BinaryOp::Neq, col_expr(None, "null_bool"), lit_bool(true)), TriBool::Unknown),
            (bin(BinaryOp::Eq, col_expr(None, "null_text"), lit_text("alpha")), TriBool::Unknown),
        ];
        for (expr, expected) in cases {
            assert_scalar_bool(&expr, &schema, &vals, &domain, expected);
        }
    });
}

#[test]
fn uninterned_text_literal_returns_internal_invariant_not_solver_unknown() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["alpha"]);
        let scopes = BTreeSet::new();
        assert_invariant_err(&eval_scalar(&lit_text("gamma"), &[], &scopes, &[], &domain));
        let uninterned_eq = bin(BinaryOp::Eq, lit_text("gamma"), lit_text("alpha"));
        assert_invariant_err(&eval_scalar(&uninterned_eq, &[], &scopes, &[], &domain));
    });
}

#[test]
fn eval_predicate_filters_unknown_and_rejects_non_bool() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["alpha"]);
        let alpha_id = domain.id_for_literal("alpha").expect("alpha must be interned");
        let schema = vec![
            col_meta(None, "b_true", SqlType::Bool),
            col_meta(None, "b_false", SqlType::Bool),
            col_meta(None, "b_null_f", SqlType::Bool),
            col_meta(None, "b_null_t", SqlType::Bool),
            col_meta(None, "i_val", SqlType::Int),
            col_meta(None, "t_val", SqlType::Text),
        ];
        let vals = vec![
            SymVal::Bool(mk_bool(false, true)),
            SymVal::Bool(mk_bool(false, false)),
            SymVal::Bool(mk_bool(true, false)),
            SymVal::Bool(mk_bool(true, true)),
            SymVal::Int(mk_int(false, 1)),
            SymVal::Text(mk_int(false, alpha_id)),
        ];

        for (expr, expected) in [
            (lit_bool(true), true),
            (col_expr(None, "b_true"), true),
            (bin(BinaryOp::Eq, lit_int(5), lit_int(5)), true),
            (lit_bool(false), false),
            (col_expr(None, "b_false"), false),
            (lit_null(), false),
            (bin(BinaryOp::Eq, lit_null(), lit_null()), false),
            (col_expr(None, "b_null_f"), false),
            (col_expr(None, "b_null_t"), false),
        ] {
            assert_predicate_eq(&expr, &schema, &vals, &domain, expected);
        }

        let scopes = BTreeSet::new();
        for expr in
            [lit_int(1), col_expr(None, "i_val"), lit_text("alpha"), col_expr(None, "t_val")]
        {
            assert_invariant_err(&eval_predicate(&expr, &schema, &scopes, &vals, &domain));
        }
    });
}

#[test]
fn is_null_and_is_not_null_are_always_two_valued() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["alpha"]);
        let alpha_id = domain.id_for_literal("alpha").expect("alpha must be interned");
        let schema = vec![
            col_meta(None, "i_val", SqlType::Int),
            col_meta(None, "i_null", SqlType::Int),
            col_meta(None, "b_val", SqlType::Bool),
            col_meta(None, "b_null", SqlType::Bool),
            col_meta(None, "t_val", SqlType::Text),
            col_meta(None, "t_null", SqlType::Text),
        ];
        let vals = vec![
            SymVal::Int(mk_int(false, 42)),
            SymVal::Int(mk_int(true, 42)),
            SymVal::Bool(mk_bool(false, false)),
            SymVal::Bool(mk_bool(true, true)),
            SymVal::Text(mk_int(false, alpha_id)),
            SymVal::null_of_type(SqlType::Text),
        ];

        for (expr, expect_null) in [
            (col_expr(None, "i_val"), false),
            (col_expr(None, "i_null"), true),
            (col_expr(None, "b_val"), false),
            (col_expr(None, "b_null"), true),
            (col_expr(None, "t_val"), false),
            (col_expr(None, "t_null"), true),
            (lit_int(0), false),
            (lit_bool(true), false),
            (lit_text("alpha"), false),
            (lit_null(), true),
        ] {
            assert_scalar_bool(
                &un(UnaryOp::IsNull, expr.clone()),
                &schema,
                &vals,
                &domain,
                tri_from_bool(expect_null),
            );
            assert_scalar_bool(
                &un(UnaryOp::IsNotNull, expr),
                &schema,
                &vals,
                &domain,
                tri_from_bool(!expect_null),
            );
        }
        assert_predicate_eq(&un(UnaryOp::IsNull, lit_null()), &schema, &vals, &domain, true);
        assert_predicate_eq(&un(UnaryOp::IsNotNull, lit_null()), &schema, &vals, &domain, false);
    });
}

#[test]
fn arithmetic_and_ordering_handle_values_and_null_propagation() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        let schema = vec![col_meta(None, "null_int", SqlType::Int)];
        let vals = vec![SymVal::Int(mk_int(true, 9))];

        for (expr, expected) in [
            (bin(BinaryOp::Add, lit_int(3), lit_int(4)), Some(7)),
            (bin(BinaryOp::Add, lit_int(-5), lit_int(2)), Some(-3)),
            (bin(BinaryOp::Sub, lit_int(3), lit_int(10)), Some(-7)),
            (un(UnaryOp::Neg, lit_int(7)), Some(-7)),
            (un(UnaryOp::Neg, lit_int(-7)), Some(7)),
            (bin(BinaryOp::Add, col_expr(None, "null_int"), lit_int(1)), None),
            (bin(BinaryOp::Sub, lit_null(), lit_int(1)), None),
            (un(UnaryOp::Neg, col_expr(None, "null_int")), None),
            (un(UnaryOp::Neg, lit_null()), None),
        ] {
            assert_scalar_int(&expr, &schema, &vals, &domain, expected);
        }

        for (expr, expected) in [
            (bin(BinaryOp::Lt, lit_int(3), lit_int(5)), TriBool::True),
            (bin(BinaryOp::Lt, lit_int(5), lit_int(5)), TriBool::False),
            (bin(BinaryOp::Lte, lit_int(5), lit_int(5)), TriBool::True),
            (bin(BinaryOp::Gt, lit_int(5), lit_int(3)), TriBool::True),
            (bin(BinaryOp::Gte, lit_int(3), lit_int(5)), TriBool::False),
            (bin(BinaryOp::Lt, col_expr(None, "null_int"), lit_int(5)), TriBool::Unknown),
            (bin(BinaryOp::Lte, lit_int(5), lit_null()), TriBool::Unknown),
            (bin(BinaryOp::Gt, lit_null(), lit_null()), TriBool::Unknown),
            (bin(BinaryOp::Gte, lit_null(), lit_int(5)), TriBool::Unknown),
        ] {
            assert_scalar_bool(&expr, &schema, &vals, &domain, expected);
        }
    });
}

#[test]
fn scalar_operator_mismatches_column_resolution_and_symbolic_eq() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["hello"]);
        let hello_id = domain.id_for_literal("hello").expect("hello must be interned");
        let schema = vec![
            col_meta(Some("orders"), "amount", SqlType::Int),
            col_meta(Some("orders"), "paid", SqlType::Bool),
            col_meta(Some("orders"), "label", SqlType::Text),
        ];
        let vals = vec![
            SymVal::Int(mk_int(false, 25)),
            SymVal::Bool(mk_bool(false, true)),
            SymVal::Text(mk_int(false, hello_id)),
        ];

        assert_scalar_int(&col_expr(Some("orders"), "amount"), &schema, &vals, &domain, Some(25));
        assert_scalar_bool(&col_expr(None, "paid"), &schema, &vals, &domain, TriBool::True);
        assert_scalar_text(&col_expr(None, "label"), &schema, &vals, &domain, Some(hello_id));
        let scopes = BTreeSet::new();
        assert!(
            eval_scalar(&lit_null(), &schema, &scopes, &vals, &domain).expect("null").is_none()
        );

        for expr in [
            bin(BinaryOp::Eq, lit_int(1), lit_bool(true)),
            bin(BinaryOp::Add, lit_null(), lit_bool(true)),
            bin(BinaryOp::Lt, lit_text("hello"), lit_null()),
            bin(BinaryOp::And, lit_null(), lit_int(5)),
            un(UnaryOp::Neg, lit_bool(true)),
            un(UnaryOp::Not, lit_int(5)),
        ] {
            assert_invariant_err(&eval_scalar(&expr, &schema, &scopes, &vals, &domain));
        }
        for expr in [col_expr(None, "missing"), col_expr(Some("other"), "amount")] {
            let unresolved = eval_scalar(&expr, &schema, &scopes, &vals, &domain);
            assert!(matches!(unresolved, Err(SolverError::Ir(IrError::UnknownColumn(_)))));
        }

        let x = SymInt { is_null: Bool::new_const("x_null"), val: Int::new_const("x_val") };
        let y = SymInt { is_null: Bool::new_const("y_null"), val: Int::new_const("y_val") };
        let sym_schema = vec![col_meta(None, "x", SqlType::Int), col_meta(None, "y", SqlType::Int)];
        let sym_vals = vec![SymVal::Int(x.clone()), SymVal::Int(y.clone())];
        let eq_pred = eval_predicate(
            &bin(BinaryOp::Eq, col_expr(None, "x"), col_expr(None, "y")),
            &sym_schema,
            &scopes,
            &sym_vals,
            &domain,
        )
        .expect("x = y predicate");
        let solver = Solver::new();
        solver.assert(&eq_pred);
        solver.assert(Bool::or(&[&x.is_null, &y.is_null]));
        assert_eq!(solver.check(), SatResult::Unsat);
    });
}

fn temporal_ladders() -> [(SqlType, [ScalarExpression; 5]); 3] {
    let mid_date = civil_date(2026, 11, 1);
    let mid_instant = civil_timestamp(2026, 11, 1, 12);
    [
        (
            SqlType::Date,
            [Date::NEG_INFINITY, Date::MIN, mid_date, Date::MAX, Date::INFINITY].map(lit_date),
        ),
        (
            SqlType::Timestamp,
            [
                Timestamp::NEG_INFINITY,
                Timestamp::MIN,
                mid_instant,
                Timestamp::MAX,
                Timestamp::INFINITY,
            ]
            .map(lit_timestamp),
        ),
        (
            SqlType::TimestampTz,
            [
                Timestamp::NEG_INFINITY,
                Timestamp::MIN,
                mid_instant,
                Timestamp::MAX,
                Timestamp::INFINITY,
            ]
            .map(lit_timestamptz),
        ),
    ]
}

#[test]
fn temporal_ordering_places_infinities_around_every_finite_value() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        let scopes = BTreeSet::new();
        for (ty, ladder) in temporal_ladders() {
            assert_eq!(infer_expr_type(&ladder[2], &[], &scopes), Ok(Some(ty)));
            assert_ladder_is_strictly_increasing(&ladder, &domain);
        }
    });
}

fn assert_ladder_is_strictly_increasing(ladder: &[ScalarExpression], domain: &TextDomain) {
    for (i, lhs) in ladder.iter().enumerate() {
        for (j, rhs) in ladder.iter().enumerate() {
            assert_ordering_matches_positions(lhs, rhs, i.cmp(&j), domain);
        }
    }
}

fn assert_ordering_matches_positions(
    lhs: &ScalarExpression,
    rhs: &ScalarExpression,
    position: std::cmp::Ordering,
    domain: &TextDomain,
) {
    for (op, expected) in [
        (BinaryOp::Lt, position.is_lt()),
        (BinaryOp::Lte, position.is_le()),
        (BinaryOp::Gt, position.is_gt()),
        (BinaryOp::Gte, position.is_ge()),
    ] {
        assert_predicate_eq(&bin(op, lhs.clone(), rhs.clone()), &[], &[], domain, expected);
    }
}

fn comparisons_with_null(null_column: &str, values: &[ScalarExpression]) -> Vec<ScalarExpression> {
    let mut out = Vec::new();
    for value in values {
        for op in [BinaryOp::Lt, BinaryOp::Gte, BinaryOp::Eq, BinaryOp::Neq] {
            out.push(bin(op, col_expr(None, null_column), value.clone()));
            out.push(bin(op, value.clone(), lit_null()));
        }
    }
    out
}

#[test]
fn temporal_comparisons_with_null_operands_are_unknown() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        let schema = vec![
            col_meta(None, "d", SqlType::Date),
            col_meta(None, "ts", SqlType::Timestamp),
            col_meta(None, "tz", SqlType::TimestampTz),
        ];
        let vals = vec![date_val(None), timestamp_val(None), timestamptz_val(None)];
        for ((_, ladder), column) in temporal_ladders().into_iter().zip(["d", "ts", "tz"]) {
            for expr in comparisons_with_null(column, &ladder) {
                assert_scalar_bool(&expr, &schema, &vals, &domain, TriBool::Unknown);
            }
            let is_null = un(UnaryOp::IsNull, col_expr(None, column));
            assert_scalar_bool(&is_null, &schema, &vals, &domain, TriBool::True);
        }
    });
}

#[test]
fn temporal_operands_reject_arithmetic_and_cross_type_comparisons() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["2026-11-01"]);
        let date = lit_date(civil_date(2026, 11, 1));
        let timestamp = lit_timestamp(civil_timestamp(2026, 11, 1, 0));
        let timestamptz = lit_timestamptz(civil_timestamp(2026, 11, 1, 0));
        let scopes = BTreeSet::new();
        for expr in [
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
        ] {
            assert_invariant_err(&eval_scalar(&expr, &[], &scopes, &[], &domain));
        }
    });
}

const ALL_TYPES: [SqlType; 8] = [
    SqlType::Int,
    SqlType::Bool,
    SqlType::Text,
    SqlType::Date,
    SqlType::Timestamp,
    SqlType::TimestampTz,
    SqlType::Numeric,
    SqlType::Opaque,
];

fn lit_typed_null(ty: SqlType) -> ScalarExpression {
    ScalarExpression::Literal(Literal::TypedNull(ty))
}

fn non_null_literal(ty: SqlType) -> Option<ScalarExpression> {
    match ty {
        SqlType::Int => Some(lit_int(1)),
        SqlType::Bool => Some(lit_bool(true)),
        SqlType::Text => Some(lit_text("alpha")),
        SqlType::Date => Some(lit_date(civil_date(2026, 11, 1))),
        SqlType::Timestamp => Some(lit_timestamp(civil_timestamp(2026, 11, 1, 12))),
        SqlType::TimestampTz => Some(lit_timestamptz(Timestamp::INFINITY)),
        SqlType::Numeric => Some(ScalarExpression::Literal(Literal::Numeric(numeric("1.5")))),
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
fn typed_nulls_evaluate_to_a_null_of_their_own_type() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        let scopes = BTreeSet::new();
        for ty in ALL_TYPES {
            let null = lit_typed_null(ty);
            assert_eq!(infer_expr_type(&null, &[], &scopes), Ok(Some(ty)));
            let value =
                eval_scalar(&null, &[], &scopes, &[], &domain).expect("typed NULL evaluates");
            let Some(value) = value else { panic!("NULL::{ty} must keep its type") };
            assert_eq!(value.sql_type(), ty);
            assert!(eval_z3_bool(value.is_null()), "NULL::{ty} must be NULL");
        }
        assert_eq!(infer_expr_type(&lit_null(), &[], &scopes), Ok(None));
    });
}

#[test]
fn comparisons_with_typed_nulls_of_every_type_are_unknown() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["alpha"]);
        for ty in ALL_TYPES {
            for expr in typed_null_comparisons(ty) {
                assert_scalar_bool(&expr, &[], &[], &domain, TriBool::Unknown);
                assert_predicate_eq(&expr, &[], &[], &domain, false);
            }
        }
    });
}

#[test]
fn is_null_on_typed_nulls_of_every_type_is_two_valued() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        for ty in ALL_TYPES {
            let null = lit_typed_null(ty);
            let is_null = un(UnaryOp::IsNull, null.clone());
            let is_not_null = un(UnaryOp::IsNotNull, null);
            assert_scalar_bool(&is_null, &[], &[], &domain, TriBool::True);
            assert_scalar_bool(&is_not_null, &[], &[], &domain, TriBool::False);
            assert_predicate_eq(&is_null, &[], &[], &domain, true);
        }
    });
}

#[test]
fn typed_bool_null_follows_kleene_logic_in_and_or_not() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        let null = || lit_typed_null(SqlType::Bool);
        let cases = [
            (bin(BinaryOp::And, lit_bool(true), null()), TriBool::Unknown),
            (bin(BinaryOp::And, null(), lit_bool(false)), TriBool::False),
            (bin(BinaryOp::And, null(), null()), TriBool::Unknown),
            (bin(BinaryOp::And, null(), lit_null()), TriBool::Unknown),
            (bin(BinaryOp::Or, null(), lit_bool(true)), TriBool::True),
            (bin(BinaryOp::Or, lit_bool(false), null()), TriBool::Unknown),
            (bin(BinaryOp::Or, null(), null()), TriBool::Unknown),
            (bin(BinaryOp::Or, lit_null(), null()), TriBool::Unknown),
            (un(UnaryOp::Not, null()), TriBool::Unknown),
        ];
        for (expr, expected) in cases {
            assert_scalar_bool(&expr, &[], &[], &domain, expected);
            assert_predicate_eq(&expr, &[], &[], &domain, expected == TriBool::True);
        }
        assert_predicate_eq(&null(), &[], &[], &domain, false);
    });
}

#[test]
fn typed_int_null_propagates_through_arithmetic() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        let scopes = BTreeSet::new();
        let null = || lit_typed_null(SqlType::Int);
        for expr in [
            bin(BinaryOp::Add, null(), lit_int(1)),
            bin(BinaryOp::Sub, lit_int(1), null()),
            bin(BinaryOp::Add, null(), null()),
            bin(BinaryOp::Sub, null(), lit_null()),
            un(UnaryOp::Neg, null()),
        ] {
            assert_eq!(infer_expr_type(&expr, &[], &scopes), Ok(Some(SqlType::Int)));
            assert_scalar_int(&expr, &[], &[], &domain, None);
        }
    });
}

#[test]
fn typed_nulls_keep_the_type_rules_an_untyped_null_escapes() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["alpha"]);
        let scopes = BTreeSet::new();
        for ty in ALL_TYPES {
            let other = non_null_literal(other_type(ty)).expect("other types have literals");
            for expr in [
                bin(BinaryOp::Eq, lit_typed_null(ty), other.clone()),
                bin(BinaryOp::Neq, other, lit_typed_null(ty)),
            ] {
                assert_invariant_err(&eval_scalar(&expr, &[], &scopes, &[], &domain));
            }
        }
        for expr in [
            bin(BinaryOp::Lt, lit_typed_null(SqlType::Text), lit_text("alpha")),
            bin(BinaryOp::Gte, lit_typed_null(SqlType::Bool), lit_null()),
            bin(BinaryOp::Lt, lit_typed_null(SqlType::Date), lit_typed_null(SqlType::Timestamp)),
            bin(BinaryOp::Add, lit_typed_null(SqlType::Date), lit_int(1)),
            un(UnaryOp::Neg, lit_typed_null(SqlType::TimestampTz)),
            un(UnaryOp::Not, lit_typed_null(SqlType::Int)),
            bin(BinaryOp::And, lit_typed_null(SqlType::Text), lit_bool(true)),
        ] {
            assert_invariant_err(&eval_scalar(&expr, &[], &scopes, &[], &domain));
        }
        assert_invariant_err(&eval_predicate(
            &lit_typed_null(SqlType::Int),
            &[],
            &scopes,
            &[],
            &domain,
        ));
    });
}

fn lit_numeric(text: &str) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Numeric(numeric(text)))
}

fn assert_scalar_numeric(expr: &ScalarExpression, domain: &TextDomain, expected: Option<&str>) {
    let empty_scopes = BTreeSet::new();
    assert_eq!(infer_expr_type(expr, &[], &empty_scopes), Ok(Some(SqlType::Numeric)), "{expr:?}");
    let val =
        eval_scalar(expr, &[], &empty_scopes, &[], domain).expect("numeric expression evaluates");
    match val {
        Some(SymVal::Numeric(sym)) => {
            assert_eq!(eval_z3_bool(&sym.is_null), expected.is_none(), "{expr:?}");
            if let Some(text) = expected {
                assert_numeric_eq(&sym.val, text);
            }
        }
        other => panic!("expected Some(SymVal::Numeric), got {other:?}"),
    }
}

#[test]
fn numeric_arithmetic_promotes_int_operands_and_follows_postgresql() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        for (expr, expected) in [
            (bin(BinaryOp::Add, lit_numeric("1.5"), lit_int(2)), "3.5"),
            (bin(BinaryOp::Sub, lit_int(2), lit_numeric("0.5")), "1.5"),
            (bin(BinaryOp::Sub, lit_numeric("5"), lit_numeric("7.5")), "-2.5"),
            (bin(BinaryOp::Add, lit_numeric("Infinity"), lit_numeric("-Infinity")), "NaN"),
            (bin(BinaryOp::Sub, lit_int(1), lit_numeric("Infinity")), "-Infinity"),
            (bin(BinaryOp::Add, lit_numeric("NaN"), lit_int(1)), "NaN"),
            (un(UnaryOp::Neg, lit_numeric("-Infinity")), "Infinity"),
            (un(UnaryOp::Neg, lit_numeric("0.001")), "-0.001"),
            (un(UnaryOp::Neg, un(UnaryOp::Neg, lit_numeric("NaN"))), "NaN"),
        ] {
            assert_scalar_numeric(&expr, &domain, Some(expected));
        }
    });
}

#[test]
fn numeric_arithmetic_with_any_null_operand_is_a_numeric_null() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        for expr in [
            bin(BinaryOp::Add, lit_null(), lit_numeric("1.5")),
            bin(BinaryOp::Sub, lit_numeric("1.5"), lit_null()),
            bin(BinaryOp::Add, lit_typed_null(SqlType::Int), lit_numeric("NaN")),
            bin(BinaryOp::Sub, lit_int(1), lit_typed_null(SqlType::Numeric)),
            un(UnaryOp::Neg, lit_typed_null(SqlType::Numeric)),
        ] {
            assert_scalar_numeric(&expr, &domain, None);
        }
    });
}

#[test]
fn numeric_comparisons_order_minus_infinity_finite_infinity_nan() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        let cases = [
            (BinaryOp::Gt, lit_int(3), lit_numeric("2.5"), TriBool::True),
            (BinaryOp::Eq, lit_numeric("1.0"), lit_int(1), TriBool::True),
            (BinaryOp::Eq, lit_numeric("NaN"), lit_numeric("NaN"), TriBool::True),
            (BinaryOp::Neq, lit_numeric("Infinity"), lit_numeric("Infinity"), TriBool::False),
            (BinaryOp::Eq, lit_numeric("0"), lit_numeric("NaN"), TriBool::False),
            (BinaryOp::Gt, lit_numeric("NaN"), lit_numeric("Infinity"), TriBool::True),
            (BinaryOp::Lte, lit_numeric("NaN"), lit_numeric("NaN"), TriBool::True),
            (BinaryOp::Lt, lit_numeric("NaN"), lit_numeric("NaN"), TriBool::False),
            (BinaryOp::Lt, lit_numeric("-Infinity"), lit_numeric("-1000000"), TriBool::True),
            (BinaryOp::Gte, lit_numeric("Infinity"), lit_int(i64::MAX), TriBool::True),
            (BinaryOp::Lte, lit_numeric("2.5"), lit_numeric("2.50"), TriBool::True),
            (BinaryOp::Lt, lit_numeric("-2.5"), lit_numeric("-2.4"), TriBool::True),
            (BinaryOp::Gt, lit_numeric("-Infinity"), lit_numeric("-Infinity"), TriBool::False),
            (BinaryOp::Lt, lit_null(), lit_numeric("1.5"), TriBool::Unknown),
            (BinaryOp::Eq, lit_numeric("NaN"), lit_null(), TriBool::Unknown),
            (BinaryOp::Gte, lit_typed_null(SqlType::Numeric), lit_int(1), TriBool::Unknown),
        ];
        for (op, left, right, expected) in cases {
            let expr = bin(op, left, right);
            assert_scalar_bool(&expr, &[], &[], &domain, expected);
            assert_predicate_eq(&expr, &[], &[], &domain, expected == TriBool::True);
        }
    });
}

#[test]
fn numeric_operands_reject_non_numeric_partners() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["alpha"]);
        for expr in [
            bin(BinaryOp::Eq, lit_numeric("1"), lit_text("alpha")),
            bin(BinaryOp::Lt, lit_date(civil_date(2026, 11, 1)), lit_numeric("1")),
            bin(BinaryOp::Add, lit_numeric("1"), lit_bool(true)),
            bin(BinaryOp::Sub, lit_typed_null(SqlType::Timestamp), lit_numeric("1")),
            un(UnaryOp::Not, lit_numeric("1")),
        ] {
            assert_invariant_err(&eval_scalar(&expr, &[], &BTreeSet::new(), &[], &domain));
        }
    });
}

#[test]
fn arithmetic_types_follow_numeric_promotion() {
    let numeric_col = col_meta(None, "amount", SqlType::Numeric);
    let int_col = col_meta(None, "qty", SqlType::Int);
    let schema = [numeric_col, int_col];
    let empty_scopes = BTreeSet::new();
    for (expr, expected) in [
        (un(UnaryOp::Neg, col_expr(None, "amount")), SqlType::Numeric),
        (un(UnaryOp::Neg, col_expr(None, "qty")), SqlType::Int),
        (un(UnaryOp::Neg, lit_null()), SqlType::Int),
        (bin(BinaryOp::Add, col_expr(None, "qty"), col_expr(None, "amount")), SqlType::Numeric),
        (bin(BinaryOp::Sub, lit_null(), col_expr(None, "amount")), SqlType::Numeric),
        (bin(BinaryOp::Sub, col_expr(None, "qty"), lit_int(1)), SqlType::Int),
        (
            bin(BinaryOp::Add, un(UnaryOp::Neg, col_expr(None, "amount")), lit_int(1)),
            SqlType::Numeric,
        ),
    ] {
        assert_eq!(infer_expr_type(&expr, &schema, &empty_scopes), Ok(Some(expected)), "{expr:?}");
    }
}

fn opaque_row() -> (Vec<OutputColumn>, Vec<SymVal>) {
    let schema = vec![
        col_meta(None, "a", SqlType::Opaque),
        col_meta(None, "b", SqlType::Opaque),
        col_meta(None, "c", SqlType::Opaque),
        col_meta(None, "missing", SqlType::Opaque),
        col_meta(None, "label", SqlType::Text),
    ];
    let vals = vec![
        opaque_val(Some(7)),
        opaque_val(Some(7)),
        opaque_val(Some(8)),
        opaque_val(None),
        text_val(Some(7)),
    ];
    (schema, vals)
}

#[test]
fn opaque_columns_compare_by_identity_with_three_valued_nulls() {
    with_z3_config(&Config::new(), || {
        let domain = empty_domain();
        let (schema, vals) = opaque_row();
        let col = |name| col_expr(None, name);
        let cases = [
            (bin(BinaryOp::Eq, col("a"), col("b")), TriBool::True),
            (bin(BinaryOp::Eq, col("a"), col("c")), TriBool::False),
            (bin(BinaryOp::Neq, col("a"), col("c")), TriBool::True),
            (bin(BinaryOp::Neq, col("b"), col("a")), TriBool::False),
            (bin(BinaryOp::Eq, col("a"), col("missing")), TriBool::Unknown),
            (bin(BinaryOp::Neq, col("missing"), col("missing")), TriBool::Unknown),
            (bin(BinaryOp::Eq, col("a"), lit_null()), TriBool::Unknown),
            (bin(BinaryOp::Neq, lit_typed_null(SqlType::Opaque), col("c")), TriBool::Unknown),
            (un(UnaryOp::IsNull, col("missing")), TriBool::True),
            (un(UnaryOp::IsNotNull, col("missing")), TriBool::False),
            (un(UnaryOp::IsNotNull, col("a")), TriBool::True),
        ];
        let empty_scopes = BTreeSet::new();
        for (expr, expected) in cases {
            assert_eq!(infer_expr_type(&expr, &schema, &empty_scopes), Ok(Some(SqlType::Bool)));
            assert_scalar_bool(&expr, &schema, &vals, &domain, expected);
            assert_predicate_eq(&expr, &schema, &vals, &domain, expected == TriBool::True);
        }
    });
}

#[test]
fn opaque_operands_reject_ordering_arithmetic_text_and_boolean_contexts() {
    with_z3_config(&Config::new(), || {
        let domain = text_domain_with(&["alpha"]);
        let (schema, vals) = opaque_row();
        let empty_scopes = BTreeSet::new();
        let col = |name| col_expr(None, name);
        for expr in [
            bin(BinaryOp::Lt, col("a"), col("b")),
            bin(BinaryOp::Gte, col("a"), lit_typed_null(SqlType::Opaque)),
            bin(BinaryOp::Lte, col("a"), lit_null()),
            bin(BinaryOp::Add, col("a"), col("b")),
            bin(BinaryOp::Sub, col("a"), lit_int(1)),
            bin(BinaryOp::Add, col("a"), lit_numeric("1")),
            un(UnaryOp::Neg, col("a")),
            un(UnaryOp::Not, col("a")),
            bin(BinaryOp::And, col("a"), lit_bool(true)),
            bin(BinaryOp::Eq, col("a"), col("label")),
            bin(BinaryOp::Neq, col("label"), col("a")),
            bin(BinaryOp::Eq, col("a"), lit_text("alpha")),
            bin(BinaryOp::Eq, col("a"), lit_int(7)),
            bin(BinaryOp::Eq, lit_typed_null(SqlType::Opaque), lit_typed_null(SqlType::Text)),
        ] {
            assert_invariant_err(&eval_scalar(&expr, &schema, &empty_scopes, &vals, &domain));
        }
        assert_invariant_err(&eval_predicate(&col("a"), &schema, &empty_scopes, &vals, &domain));
    });
}
