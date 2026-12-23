use std::cmp::Ordering;

use super::ScalarCx;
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

    fn eval(&self, expr: &Expr) -> Result<Option<SymVal>, SolverError> {
        super::eval_scalar(expr, &self.schema, &self.vals, &ScalarCx::new(&self.domain))
    }

    fn predicate(&self, expr: &Expr) -> Result<Bool, SolverError> {
        super::eval_predicate(expr, &self.schema, &self.vals, &ScalarCx::new(&self.domain))
    }

    fn type_of(&self, expr: &Expr) -> Result<Option<SqlType>, IrError> {
        expression_type(&self.schema, expr).map(|ty| ty.map(|ty| ty.sql))
    }

    fn value_of(&self, expr: &Expr, ty: SqlType) -> SymVal {
        assert_eq!(self.type_of(expr), Ok(Some(ty)), "{expr:?}");
        let value = self.eval(expr).expect("well-typed expressions evaluate");
        value.unwrap_or_else(|| panic!("{expr:?} must evaluate to a {ty}"))
    }

    fn assert_truth(&self, expr: &Expr, expected: TriBool) {
        let value = self.value_of(expr, SqlType::Bool);
        let actual = value.as_bool().expect("bool");
        assert_eq!(eval_z3_bool(&actual.is_null), expected == Unknown, "is_null: {expr:?}");
        assert_eq!(eval_z3_bool(&actual.is_true()), expected == True, "is_true: {expr:?}");
        assert_eq!(eval_z3_bool(&actual.is_false()), expected == False, "is_false: {expr:?}");
        if expected != Unknown {
            assert_eq!(eval_z3_bool(&actual.val), expected == True, "val: {expr:?}");
        }
        self.assert_filter(expr, expected == True);
    }

    fn assert_filter(&self, expr: &Expr, keeps_row: bool) {
        let predicate = self.predicate(expr).expect("predicate evaluates");
        assert_eq!(eval_z3_bool(&predicate), keeps_row, "WHERE {expr:?}");
    }

    fn assert_value(&self, expr: &Expr, expected: &SymVal) {
        assert_same_val(&self.value_of(expr, expected.sql_type()), expected);
    }
}

/// A column of every type. Int, bool and text NULLs carry a non-NULL neighbour's payload, so
/// comparing a NULL by its payload would be caught; `text_id_7` shares `token`'s raw id.
fn sample_row() -> Env {
    let predicate = ["alpha", "beta", "2026-11-01"]
        .iter()
        .fold(bool_lit(true), |all, text| and(all, eq(ucol("s"), text_lit(text))));
    let domain = TextDomain::from_plans([&filter(scan("t"), predicate)]);
    let alpha = domain.id_for_literal("alpha").expect("alpha must be interned");
    let columns = [
        ("five", SymVal::Int(mk_int(false, 5))),
        ("null_int", SymVal::Int(mk_int(true, 5))),
        ("yes", SymVal::Bool(mk_bool(Nullity::Present, true))),
        ("no", SymVal::Bool(mk_bool(Nullity::Present, false))),
        ("null_false", SymVal::Bool(mk_bool(Nullity::Null, false))),
        ("null_true", SymVal::Bool(mk_bool(Nullity::Null, true))),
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
fn kleene_logic_and_comparisons_treat_nulls_as_unknown_and_typed_nulls_keep_their_type() {
    let env = sample_row();
    for ty in ALL_SQL_TYPES {
        assert_comparisons(&env, ty);
    }
    assert_eq!(env.type_of(&null_lit()), Ok(None));
    assert!(env.eval(&null_lit()).expect("untyped NULL evaluates").is_none());
    let typed_null = typed_null_lit(SqlType::Bool);
    let literals = [(bool_lit(true), True), (bool_lit(false), False), (typed_null, Unknown)];
    let columns = [("yes", True), ("no", False), ("null_false", Unknown), ("null_true", Unknown)]
        .map(|(name, truth)| (ucol(name), truth));
    let bools = [literals.as_slice(), &columns].concat();
    for (operand, truth) in &bools {
        env.assert_truth(operand, *truth);
    }
    env.assert_filter(&null_lit(), false);
    let operands = [bools.as_slice(), &[(null_lit(), Unknown)]].concat();
    for (lhs, lhs_truth) in operands.iter().cloned() {
        env.assert_truth(&unary(UnaryOp::Not, lhs.clone()), lhs_truth.kleene_not());
        for (rhs, rhs_truth) in operands.iter().cloned() {
            let and = and(lhs.clone(), rhs.clone());
            env.assert_truth(&and, lhs_truth.min(rhs_truth));
            env.assert_truth(&or(lhs.clone(), rhs), lhs_truth.max(rhs_truth));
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

fn comparable_operands(ty: SqlType) -> (Vec<Vec<Expr>>, Vec<Expr>) {
    let dates = [Date::NEG_INFINITY, Date::MIN, civil_date(2026, 11, 1), Date::MAX, Date::INFINITY];
    let instants = [
        Timestamp::NEG_INFINITY,
        Timestamp::MIN,
        civil_timestamp(2026, 11, 1, 12),
        Timestamp::MAX,
        Timestamp::INFINITY,
    ];
    let ladder = |values: [Expr; 5]| values.map(|value| vec![value]).to_vec();
    let int_class = |value| vec![int_lit(value)];
    match ty {
        SqlType::Int => (
            vec![int_class(0), int_class(3), vec![int_lit(5), ucol("five")], int_class(6)],
            vec![ucol("null_int")],
        ),
        SqlType::Bool => (
            vec![vec![bool_lit(false), ucol("no")], vec![bool_lit(true), ucol("yes")]],
            vec![ucol("null_false"), ucol("null_true")],
        ),
        SqlType::Text => (
            vec![vec![text_lit("alpha"), ucol("alpha")], vec![text_lit("beta")]],
            vec![ucol("null_text")],
        ),
        SqlType::Date => (ladder(dates.map(date_lit)), vec![ucol("d")]),
        SqlType::Timestamp => (ladder(instants.map(timestamp_lit)), vec![ucol("ts")]),
        SqlType::TimestampTz => (ladder(instants.map(timestamptz_lit)), vec![ucol("tz")]),
        SqlType::Numeric => (
            vec![
                vec![numeric_lit("-Infinity")],
                vec![numeric_lit("-1000000")],
                vec![numeric_lit("-2.5")],
                vec![numeric_lit("-2.4")],
                vec![numeric_lit("0")],
                vec![numeric_lit("1.0"), int_lit(1)],
                vec![numeric_lit("1.5"), ucol("amount")],
                vec![numeric_lit("2.5"), numeric_lit("2.50")],
                vec![numeric_lit("3"), int_lit(3)],
                vec![numeric_lit("9223372036854775807"), int_lit(i64::MAX)],
                vec![numeric_lit("Infinity")],
                vec![numeric_lit("NaN")],
            ],
            Vec::new(),
        ),
        SqlType::Opaque => (
            vec![vec![ucol("token"), ucol("same_token")], vec![ucol("other_token")]],
            vec![ucol("null_token")],
        ),
    }
}

/// `NULL::type` keeps its type, equal operands compare equal and the others by class order,
/// ordering comparisons only for orderable types; every comparison with a NULL is unknown.
fn assert_comparisons(env: &Env, ty: SqlType) {
    let (classes, null_columns) = comparable_operands(ty);
    let comparisons = if ty.is_orderable() { &COMPARISONS[..] } else { &COMPARISONS[..2] };
    for class in &classes {
        assert_eq!(env.type_of(&class[0]), Ok(Some(ty)), "{class:?}");
    }
    let ranked: Vec<(usize, &Expr)> = (0..)
        .zip(&classes)
        .flat_map(|(rank, class)| class.iter().map(move |operand| (rank, operand)))
        .collect();
    for &(lhs_rank, lhs) in &ranked {
        env.assert_truth(&is_null(lhs.clone()), False);
        env.assert_truth(&is_not_null(lhs.clone()), True);
        for &(rhs_rank, rhs) in &ranked {
            for (op, holds) in comparisons {
                let expected = TriBool::from(holds(lhs_rank.cmp(&rhs_rank)));
                env.assert_truth(&bin(*op, lhs.clone(), rhs.clone()), expected);
            }
        }
    }
    let typed_null = typed_null_lit(ty);
    assert_same_val(&env.value_of(&typed_null, ty), &SymVal::null_of_type(ty));
    let nulls = [[null_lit(), typed_null].as_slice(), &null_columns].concat();
    for null in &nulls {
        env.assert_truth(&is_null(null.clone()), True);
        env.assert_truth(&is_not_null(null.clone()), False);
        for operand in ranked.iter().map(|&(_, operand)| operand).chain(&nulls) {
            for (op, _) in comparisons {
                env.assert_truth(&bin(*op, null.clone(), operand.clone()), Unknown);
                env.assert_truth(&bin(*op, operand.clone(), null.clone()), Unknown);
            }
        }
    }
}

#[test]
fn qualified_columns_read_their_value_and_symbolic_equality_excludes_nulls() {
    let x = SymInt { is_null: Bool::new_const("x_null"), val: Int::new_const("x_val") };
    let y = SymInt { is_null: Bool::new_const("y_null"), val: Int::new_const("y_val") };
    let columns = vec![
        (col_meta(Some("orders"), "amount", SqlType::Int), SymVal::Int(mk_int(false, 25))),
        (col_meta(None, "x", SqlType::Int), SymVal::Int(x.clone())),
        (col_meta(None, "y", SqlType::Int), SymVal::Int(y.clone())),
    ];
    let env = Env::new(TextDomain::from_plans([]), columns);
    env.assert_value(&public_qcol("orders", "amount"), &int_val(Some(25)));
    let x_eq_y = env.predicate(&eq(ucol("x"), ucol("y"))).expect("x = y predicate");
    assert_unsat([x_eq_y, Bool::or(&[&x.is_null, &y.is_null])]);
}

#[test]
fn case_returns_the_first_true_branch_and_falls_through_false_and_null_for_every_type() {
    let env = sample_row();
    for ty in ALL_SQL_TYPES.into_iter().filter(|ty| *ty != SqlType::Opaque) {
        let (values, _) = comparable_operands(ty);
        let [first, second] = [0, 1].map(|class| values[class][0].clone());
        let [is_first, is_second, is_null] = [&first, &second, &typed_null_lit(ty)]
            .map(|value| env.eval(value).unwrap().expect("a typed value"));
        for (branches, otherwise, expected) in [
            ([(ucol("yes"), &first), (ucol("yes"), &second)], null_lit(), &is_first),
            ([(ucol("no"), &first), (ucol("yes"), &second)], null_lit(), &is_second),
            ([(ucol("null_true"), &first), (null_lit(), &first)], second.clone(), &is_second),
            ([(ucol("yes"), &null_lit()), (ucol("yes"), &first)], second.clone(), &is_null),
            ([(ucol("no"), &first), (ucol("null_false"), &second)], null_lit(), &is_null),
        ] {
            let branches = branches.map(|(condition, value)| (condition, value.clone()));
            env.assert_value(&case_when(branches, otherwise), expected);
        }
    }
    for (name, expected) in [("yes", opaque_val(Some(7))), ("null_true", opaque_val(Some(8)))] {
        let expr = case_when([(ucol(name), ucol("token"))], ucol("other_token"));
        env.assert_value(&expr, &expected);
    }
    let untyped = case_when([(ucol("yes"), null_lit())], null_lit());
    env.assert_value(&untyped, &text_val(None));
    for ill_typed in [
        case_when([(ucol("yes"), int_lit(1))], text_lit("alpha")),
        case_when([(ucol("yes"), int_lit(1))], numeric_lit("1")),
        case_when([(ucol("five"), int_lit(1))], int_lit(2)),
    ] {
        assert_invariant_err(&env.eval(&ill_typed));
    }
}

#[test]
fn a_symbolic_condition_picks_each_case_value_with_its_null_flag() {
    let int = |name: &str| SymInt {
        is_null: Bool::new_const(format!("{name}_null")),
        val: Int::new_const(format!("{name}_val")),
    };
    let flag = SymBool { is_null: Bool::new_const("c_null"), val: Bool::new_const("c_val") };
    let (x, y) = (SymVal::Int(int("x")), SymVal::Int(int("y")));
    let columns = vec![
        (col_meta(None, "c", SqlType::Bool), SymVal::Bool(flag.clone())),
        (col_meta(None, "x", SqlType::Int), x.clone()),
        (col_meta(None, "y", SqlType::Int), y.clone()),
    ];
    let env = Env::new(TextDomain::from_plans([]), columns);
    let picked = env.value_of(&case_when([(ucol("c"), ucol("x"))], ucol("y")), SqlType::Int);
    assert_unsat([flag.is_true(), picked.is_not_distinct_from(&x).unwrap().not()]);
    assert_unsat([flag.is_true().not(), picked.is_not_distinct_from(&y).unwrap().not()]);
}

fn literal_of_another_type(ty: SqlType) -> Expr {
    match ty {
        SqlType::Int | SqlType::Numeric | SqlType::Opaque => text_lit("alpha"),
        SqlType::Bool
        | SqlType::Text
        | SqlType::Date
        | SqlType::Timestamp
        | SqlType::TimestampTz => int_lit(1),
    }
}

fn uninterned_text_and_ill_typed_operands() -> Vec<Expr> {
    let date = date_lit(civil_date(2026, 11, 1));
    let timestamp = timestamp_lit(civil_timestamp(2026, 11, 1, 0));
    let timestamptz = timestamptz_lit(civil_timestamp(2026, 11, 1, 0));
    let token = || ucol("token");
    vec![
        text_lit("gamma"),
        eq(text_lit("gamma"), text_lit("alpha")),
        eq(int_lit(1), bool_lit(true)),
        add(null_lit(), bool_lit(true)),
        lt(text_lit("alpha"), null_lit()),
        and(null_lit(), int_lit(5)),
        unary(UnaryOp::Neg, bool_lit(true)),
        unary(UnaryOp::Not, int_lit(5)),
        add(date.clone(), int_lit(1)),
        sub(timestamp.clone(), timestamp.clone()),
        unary(UnaryOp::Neg, timestamptz.clone()),
        lt(date.clone(), timestamp.clone()),
        gte(timestamp.clone(), timestamptz.clone()),
        gt(timestamptz.clone(), date.clone()),
        lte(date.clone(), int_lit(0)),
        lt(text_lit("2026-11-01"), date.clone()),
        eq(date.clone(), timestamp.clone()),
        neq(timestamp, timestamptz),
        eq(numeric_lit("1"), text_lit("alpha")),
        lt(date, numeric_lit("1")),
        add(numeric_lit("1"), bool_lit(true)),
        sub(typed_null_lit(SqlType::Timestamp), numeric_lit("1")),
        unary(UnaryOp::Not, numeric_lit("1")),
        lt(token(), ucol("same_token")),
        gte(token(), typed_null_lit(SqlType::Opaque)),
        lte(token(), null_lit()),
        add(token(), ucol("same_token")),
        sub(token(), int_lit(1)),
        mul(token(), int_lit(0)),
        mul(bool_lit(true), numeric_lit("1")),
        add(token(), numeric_lit("1")),
        unary(UnaryOp::Neg, token()),
        unary(UnaryOp::Not, token()),
        and(token(), bool_lit(true)),
        eq(token(), ucol("text_id_7")),
        neq(ucol("text_id_7"), token()),
        eq(token(), text_lit("alpha")),
        eq(token(), int_lit(7)),
        eq(typed_null_lit(SqlType::Opaque), typed_null_lit(SqlType::Text)),
    ]
}

fn typed_null_mismatches() -> Vec<Expr> {
    let other_typed = ALL_SQL_TYPES.into_iter().flat_map(|ty| {
        let other = literal_of_another_type(ty);
        [eq(typed_null_lit(ty), other.clone()), neq(other, typed_null_lit(ty))]
    });
    other_typed
        .chain([
            lt(typed_null_lit(SqlType::Text), text_lit("alpha")),
            gte(typed_null_lit(SqlType::Bool), null_lit()),
            lt(typed_null_lit(SqlType::Date), typed_null_lit(SqlType::Timestamp)),
            add(typed_null_lit(SqlType::Date), int_lit(1)),
            unary(UnaryOp::Neg, typed_null_lit(SqlType::TimestampTz)),
            unary(UnaryOp::Not, typed_null_lit(SqlType::Int)),
            and(typed_null_lit(SqlType::Text), bool_lit(true)),
        ])
        .collect()
}

#[test]
fn products_follow_postgresql_for_every_operand_type() {
    let env = sample_row();
    let null_int = || typed_null_lit(SqlType::Int);
    for (expr, expected) in [
        (mul(int_lit(-3), int_lit(4)), Some(-12)),
        (mul(ucol("five"), ucol("five")), Some(25)),
        (mul(ucol("null_int"), int_lit(0)), None),
        (mul(int_lit(0), null_lit()), None),
        (mul(null_int(), null_int()), None),
    ] {
        env.assert_value(&expr, &int_val(expected));
    }
    for (expr, expected) in [
        (mul(ucol("five"), ucol("amount")), Some("7.5")),
        (mul(ucol("amount"), numeric_lit("-0.5")), Some("-0.75")),
        (mul(int_lit(-2), numeric_lit("Infinity")), Some("-Infinity")),
        (mul(numeric_lit("-Infinity"), int_lit(0)), Some("NaN")),
        (mul(int_lit(0), numeric_lit("NaN")), Some("NaN")),
        (mul(null_lit(), numeric_lit("0")), None),
        (mul(numeric_lit("NaN"), typed_null_lit(SqlType::Int)), None),
    ] {
        env.assert_value(&expr, &numeric_val(expected));
    }
}

#[test]
fn arithmetic_follows_postgresql_and_uninterned_or_ill_typed_operands_are_internal_invariants() {
    let env = sample_row();
    let null_int = || typed_null_lit(SqlType::Int);
    for (expr, expected) in [
        (add(int_lit(3), int_lit(4)), Some(7)),
        (add(int_lit(-5), int_lit(2)), Some(-3)),
        (sub(int_lit(3), int_lit(10)), Some(-7)),
        (sub(ucol("five"), int_lit(1)), Some(4)),
        (unary(UnaryOp::Neg, int_lit(7)), Some(-7)),
        (unary(UnaryOp::Neg, int_lit(-7)), Some(7)),
        (unary(UnaryOp::Neg, ucol("five")), Some(-5)),
        (add(ucol("null_int"), int_lit(1)), None),
        (sub(null_lit(), int_lit(1)), None),
        (unary(UnaryOp::Neg, ucol("null_int")), None),
        (unary(UnaryOp::Neg, null_lit()), None),
        (add(null_int(), int_lit(1)), None),
        (sub(int_lit(1), null_int()), None),
        (add(null_int(), null_int()), None),
        (sub(null_int(), null_lit()), None),
        (unary(UnaryOp::Neg, null_int()), None),
    ] {
        env.assert_value(&expr, &int_val(expected));
    }
    for (expr, expected) in [
        (add(numeric_lit("1.5"), int_lit(2)), Some("3.5")),
        (sub(int_lit(2), numeric_lit("0.5")), Some("1.5")),
        (add(ucol("five"), ucol("amount")), Some("6.5")),
        (sub(int_lit(1), numeric_lit("Infinity")), Some("-Infinity")),
        (add(numeric_lit("NaN"), int_lit(1)), Some("NaN")),
        (unary(UnaryOp::Neg, ucol("amount")), Some("-1.5")),
        (add(unary(UnaryOp::Neg, ucol("amount")), int_lit(1)), Some("-0.5")),
        (add(null_lit(), numeric_lit("1.5")), None),
        (sub(numeric_lit("1.5"), null_lit()), None),
        (sub(null_lit(), ucol("amount")), None),
        (add(typed_null_lit(SqlType::Int), numeric_lit("NaN")), None),
        (sub(int_lit(1), typed_null_lit(SqlType::Numeric)), None),
        (unary(UnaryOp::Neg, typed_null_lit(SqlType::Numeric)), None),
    ] {
        env.assert_value(&expr, &numeric_val(expected));
    }
    for expr in [uninterned_text_and_ill_typed_operands(), typed_null_mismatches()].concat() {
        assert_invariant_err(&env.eval(&expr));
    }
    for predicate in [
        int_lit(1),
        ucol("five"),
        text_lit("alpha"),
        ucol("alpha"),
        ucol("token"),
        typed_null_lit(SqlType::Int),
    ] {
        assert_invariant_err(&env.predicate(&predicate));
    }
}

fn fixed(precision: u16, scale: i16) -> UnaryOp {
    UnaryOp::CastToNumeric(NumericTypmod::new(precision, scale).expect("a valid typmod"))
}

#[test]
fn rounding_casts_round_half_away_from_zero_and_keep_null_and_nan() {
    let env = sample_row();
    for (operand, expected) in [
        ("2.5", 3),
        ("-2.5", -3),
        ("2.4", 2),
        ("-2.4", -2),
        ("0.5", 1),
        ("-0.5", -1),
        ("0.499999", 0),
        ("7", 7),
        ("99999999999999999.5", 100_000_000_000_000_000),
    ] {
        let cast = unary(UnaryOp::CastToInt, numeric_lit(operand));
        env.assert_value(&cast, &int_val(Some(expected)));
    }
    for (cast, operand, expected) in [
        (fixed(3, 2), "1.005", "1.01"),
        (fixed(3, 2), "-1.005", "-1.01"),
        (fixed(3, 2), "1.0049", "1"),
        (fixed(3, 2), "9.994", "9.99"),
        (fixed(3, 2), "-9.994", "-9.99"),
        (fixed(3, 2), "NaN", "NaN"),
        (fixed(2, -3), "12500", "13000"),
        (fixed(2, -3), "-12500", "-13000"),
        (fixed(2, -3), "499", "0"),
        (fixed(2, 4), "0.00985", "0.0099"),
        (fixed(1000, 1000), "0.5", "0.5"),
    ] {
        env.assert_value(&unary(cast, numeric_lit(operand)), &numeric_val(Some(expected)));
    }
    for null in [null_lit(), typed_null_lit(SqlType::Numeric)] {
        env.assert_value(&unary(UnaryOp::CastToInt, null.clone()), &int_val(None));
        env.assert_value(&unary(fixed(3, 2), null), &numeric_val(None));
    }
}

#[test]
fn a_cast_raises_exactly_where_the_type_cannot_hold_the_rounded_value() {
    let raises = |cast: &UnaryOp, value: Option<&str>| {
        eval_z3_bool(&super::cast_error(cast, &numeric_val(value)).expect("a numeric operand"))
    };
    let domain = TextDomain::from_plans([]);
    let cx = ScalarCx::new(&domain);
    for (cast, held, too_large) in [
        (UnaryOp::CastToInt, "123456789012345678901234567890.5", None),
        (fixed(3, 2), "9.994", Some("9.995")),
        (fixed(3, 2), "-9.994", Some("-9.995")),
        (fixed(2, -3), "99499", Some("99500")),
        (fixed(2, 4), "0.00994", Some("0.00995")),
    ] {
        assert!(!raises(&cast, None), "{cast:?} of NULL");
        assert!(!raises(&cast, Some(held)), "{cast:?} of {held}");
        assert_eq!(raises(&cast, Some("NaN")), cast == UnaryOp::CastToInt, "{cast:?} of NaN");
        for value in too_large.into_iter().chain(["Infinity", "-Infinity"]) {
            assert!(raises(&cast, Some(value)), "{cast:?} of {value}");
            let stand_in = super::eval_unary(&cast, Some(&numeric_val(Some(value))), &cx)
                .expect("a cast has a value")
                .expect("a cast has a type");
            assert!(!eval_z3_bool(stand_in.is_null()), "{cast:?} of {value} is not NULL");
        }
    }
    for op in [UnaryOp::Not, UnaryOp::Neg, UnaryOp::IsNull, UnaryOp::IsNotNull] {
        assert!(!raises(&op, Some("NaN")), "{op:?} raises no error");
    }
}

#[test]
fn only_a_value_known_to_fit_the_scale_skips_rounding() {
    let three = Real::from_rational(3, 1);
    let cents = |scale| {
        let units = Int::new_const("units").to_real() / Real::from_rational(100, 1);
        SymNumericVal::finite(units, Some(scale))
    };
    let unchanged = cents(2).round_to_typmod(NumericTypmod::new(40, 2).unwrap());
    let raises = cents(2).typmod_cast_raises(NumericTypmod::new(40, 2).unwrap());
    assert_unsat([raises.not(), unchanged.finite.eq(&cents(2).finite).not()]);
    let rounded = |value: &SymNumericVal| value.round_to_typmod(NumericTypmod::new(40, 0).unwrap());
    for (left, right, expected) in [("1.5", "1", "3"), ("1", "1.5", "3"), ("2", "0.5", "3")] {
        assert_numeric_eq(&rounded(&numeric_sym(left).add(&numeric_sym(right))), expected);
        assert_numeric_eq(&rounded(&numeric_sym(left).sub(&numeric_sym(right).negate())), expected);
    }
    let whole = SymNumeric::non_null(numeric_sym("3"));
    let half = SymNumeric::non_null(numeric_sym("2.5"));
    for (take, new, old) in [(true, &half, &whole), (false, &whole, &half)] {
        let chosen = SymNumeric::ite(&Bool::from_bool(take), new, old);
        assert_numeric_eq(&rounded(&chosen.val), "3");
        assert!(eval_z3_bool(&chosen.val.round_to_int().to_real().eq(&three)));
    }
}

#[test]
fn a_rounded_value_is_the_nearest_one_away_from_zero_and_fits_the_precision() {
    let x = SymNumericVal::finite(Real::new_const("x"), None);
    let operand = SymVal::Numeric(SymNumeric::non_null(x.clone()));
    let half = Real::from_rational(1, 2);
    let domain = TextDomain::from_plans([]);
    let cx = ScalarCx::new(&domain);
    let whole = super::eval_unary(&UnaryOp::CastToInt, Some(&operand), &cx).unwrap().unwrap();
    let whole = whole.as_int().unwrap().val.to_real();
    let distance = &x.finite - &whole;
    let near = Bool::and(&[distance.le(&half), distance.ge(half.unary_minus())]);
    let away_from_zero = Bool::and(&[
        x.finite.gt(real_zero()).implies(distance.lt(&half)),
        x.finite.lt(real_zero()).implies(distance.gt(half.unary_minus())),
    ]);
    assert_unsat([Bool::and(&[near, away_from_zero]).not()]);

    let raises = super::cast_error(&fixed(3, 2), &operand).unwrap();
    let cents = super::eval_unary(&fixed(3, 2), Some(&operand), &cx).unwrap().unwrap();
    let cents = &cents.as_numeric().unwrap().val.finite;
    let distance = &x.finite - cents;
    let half_cent = Real::from_rational(1, 200);
    let near = Bool::and(&[distance.le(&half_cent), distance.ge(half_cent.unary_minus())]);
    assert_unsat([Bool::or(&[&raises, &near]).not()]);
    let limit = Real::from_rational(999, 100);
    assert_unsat([Bool::or(&[cents.gt(&limit), cents.lt(limit.unary_minus())])]);
}
