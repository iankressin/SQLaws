use crate::test_support::TriBool::{False, True, Unknown};
use crate::test_support::*;

use super::{NumericKind, SymBool, SymInt, SymTable, SymVal, rounding_limit_domain, sum_numerics};

fn assert_zero_payload(null: &SymVal) {
    match null {
        SymVal::Int(sym)
        | SymVal::Text(sym)
        | SymVal::Date(sym)
        | SymVal::Timestamp(sym)
        | SymVal::TimestampTz(sym)
        | SymVal::Opaque(sym) => assert_eq!(sym.val.simplify().as_i64(), Some(0)),
        SymVal::Bool(sym) => assert!(!eval_z3_bool(&sym.val)),
        SymVal::Numeric(sym) => assert_numeric_eq(&sym.val, "0"),
    }
}

#[test]
fn typed_nulls_report_their_type_and_zero_payload_and_expose_only_their_own_accessors() {
    for ty in ALL_SQL_TYPES {
        let null = SymVal::null_of_type(ty);
        assert_eq!(null.sql_type(), ty);
        assert!(eval_z3_bool(null.is_null()), "{ty}");
        let int_encoded_orderable = ty.is_orderable() && ty != SqlType::Numeric;
        assert_eq!(null.as_int_orderable().is_ok(), int_encoded_orderable, "{ty}");
        assert_eq!(null.as_int().is_ok(), ty == SqlType::Int, "{ty}");
        assert_eq!(null.as_bool().is_ok(), ty == SqlType::Bool, "{ty}");
        assert_eq!(null.as_numeric().is_ok(), ty == SqlType::Numeric, "{ty}");
        assert_eq!(null.is_numeric(), ty == SqlType::Numeric, "{ty}");
        let promotable = matches!(ty, SqlType::Int | SqlType::Numeric);
        assert_eq!(null.to_numeric().is_ok(), promotable, "{ty}");
        assert_zero_payload(&null);
    }
}

const KLEENE_INPUTS: [(Nullity, bool, TriBool); 4] = [
    (Nullity::Present, true, True),
    (Nullity::Present, false, False),
    (Nullity::Null, false, Unknown),
    (Nullity::Null, true, Unknown),
];

#[test]
fn kleene_truth_tables_and_symbolic_identities_hold() {
    for (nullity, val, kind) in KLEENE_INPUTS {
        let lhs = mk_bool(nullity, val);
        assert_eq!(eval_z3_bool(&lhs.kleene_not().val), !val);
        for (r_nullity, r_val, r_kind) in KLEENE_INPUTS {
            let rhs = mk_bool(r_nullity, r_val);
            let and = (lhs.kleene_and(&rhs), kind.min(r_kind), "AND");
            let or = (lhs.kleene_or(&rhs), kind.max(r_kind), "OR");
            for (result, expected, op) in [and, or] {
                assert_eq!(eval_z3_bool(&result.val), expected == True, "{kind:?} {op} {r_kind:?}");
            }
        }
    }
    let a = SymBool { is_null: Bool::new_const("a_null"), val: Bool::new_const("a_val") };
    let b = SymBool { is_null: Bool::new_const("b_null"), val: Bool::new_const("b_val") };
    let lhs = SymVal::Bool(a.kleene_and(&b).kleene_not());
    let rhs = SymVal::Bool(a.kleene_not().kleene_or(&b.kleene_not()));
    let de_morgan = lhs.is_not_distinct_from(&rhs).expect("matching SymBool variants");
    assert_unsat([de_morgan.not()]);
    let x =
        SymVal::Int(SymInt { is_null: Bool::new_const("x_null"), val: Int::new_const("x_val") });
    let reflexive = x.is_not_distinct_from(&x).expect("same SymInt");
    assert_unsat([reflexive.not()]);
}

fn equality_samples() -> [[SymVal; 4]; 7] {
    let int = |is_null, val| SymVal::Int(mk_int(is_null, val));
    let text = |is_null, val| SymVal::Text(mk_int(is_null, val));
    let boolean = |nullity, val| SymVal::Bool(mk_bool(nullity, val));
    let (day, noon) = (civil_date(2026, 11, 1), civil_timestamp(2026, 11, 1, 12));
    let (ts, tz) = (timestamp_val, timestamptz_val);
    [
        [int(false, 5), int(false, 6), int(true, 5), int(true, 99)],
        [
            boolean(Nullity::Present, true),
            boolean(Nullity::Present, false),
            boolean(Nullity::Null, true),
            boolean(Nullity::Null, false),
        ],
        [text(false, 1), text(false, 2), text(true, 1), text(true, 7)],
        [date_val(Some(day)), date_val(Some(Date::INFINITY)), date_val(None), date_val(None)],
        [ts(Some(noon)), ts(Some(Timestamp::NEG_INFINITY)), ts(None), ts(None)],
        [tz(Some(Timestamp::INFINITY)), tz(Some(Timestamp::NEG_INFINITY)), tz(None), tz(None)],
        [opaque_val(Some(3)), opaque_val(Some(4)), opaque_val(None), opaque_val(None)],
    ]
}

fn mismatched_pairs() -> [(SymVal, SymVal); 10] {
    let epoch = civil_timestamp(2000, 1, 1, 0);
    let epoch_date = || date_val(Some(civil_date(2000, 1, 1)));
    let (wall_clock, instant) = (timestamp_val(Some(epoch)), timestamptz_val(Some(epoch)));
    [
        (int_val(Some(5)), bool_val(Some(true))),
        (int_val(Some(5)), text_val(Some(1))),
        (bool_val(Some(true)), text_val(Some(1))),
        (epoch_date(), wall_clock.clone()),
        (wall_clock.clone(), instant.clone()),
        (instant, epoch_date()),
        (epoch_date(), int_val(Some(0))),
        (text_val(Some(0)), wall_clock),
        (opaque_val(Some(3)), text_val(Some(3))),
        (opaque_val(Some(3)), int_val(Some(3))),
    ]
}

#[test]
fn equality_operations_handle_values_nulls_and_type_mismatches() {
    for [value, different, null, other_null] in equality_samples() {
        for (lhs, rhs, not_distinct) in [
            (&value, &value, true),
            (&value, &different, false),
            (&value, &null, false),
            (&null, &value, false),
            (&null, &other_null, true),
        ] {
            let indistinct = lhs.is_not_distinct_from(rhs).expect("same type");
            assert_eq!(eval_z3_bool(&indistinct), not_distinct, "{lhs:?} {rhs:?}");
        }
    }
    for (first, second) in mismatched_pairs() {
        for (lhs, rhs) in [(&first, &second), (&second, &first)] {
            assert_invariant_err(&lhs.is_not_distinct_from(rhs));
            assert_invariant_err(&lhs.sql_eq(rhs));
            assert_invariant_err(&lhs.require_same_type(rhs));
        }
    }
}

fn assert_resolves(schema: OutputSchema, cases: &[(ColumnRef, Result<usize, &str>)]) {
    let table = SymTable { schema, rows: Vec::new() };
    for (column, expected) in cases {
        let resolved = table.resolve(column);
        assert!(matches!(resolved, Ok(_) | Err(SolverError::Ir(_))), "{column:?}: {resolved:?}");
        let resolved = resolved.map_err(|error| error.to_string());
        assert_eq!(resolved, expected.map_err(str::to_owned), "{column:?}");
    }
}

#[test]
fn sym_table_resolve_forwards_ir_positions_for_unqualified_duplicated_and_empty_scope_columns() {
    let id_twice = [SqlType::Int, SqlType::Text].map(|ty| col_meta(Some("users"), "id", ty));
    let schema = [id_twice.to_vec(), vec![col_meta(None, "total", SqlType::Int)]].concat();
    let cases = [
        (uref("total"), Ok(2)),
        (qref("users", "id"), Err("ambiguous column `id`")),
        (qref("users", "total"), Err("unknown column `public.users.total`")),
    ];
    assert_resolves(OutputSchema::from_columns(schema), &cases);
    let (s1, s2) = (TableName::qualified("s1", "orders"), TableName::qualified("s2", "orders"));
    let scopes = BTreeSet::from([s1.qualifier(), s2.qualifier()]);
    let only_s1 = scoped_col(s1.qualifier(), "only_s1", SqlType::Int);
    let cases = [
        (qref_in(s1, "only_s1"), Ok(0)),
        (
            qref_in(RelationName::new("orders"), "only_s1"),
            Err("ambiguous table reference `orders`"),
        ),
        (qref_in(s2, "only_s1"), Err("unknown column `s2.orders.only_s1`")),
    ];
    assert_resolves(OutputSchema::with_scopes(vec![only_s1], scopes), &cases);
}

#[test]
fn kinds_literals_and_sums_follow_postgresql() {
    let kinds =
        [NumericKind::NegInfinity, NumericKind::Finite, NumericKind::Infinity, NumericKind::NaN];
    for (code, kind) in (0..).zip(kinds) {
        assert_eq!(kind.code(), code);
        assert_eq!(NumericKind::from_code(i128::from(code)), Some(kind));
    }
    assert_eq!(NumericKind::from_code(i128::MAX), None);
    let huge = format!("-{}.{}", "9".repeat(60), "1".repeat(40));
    assert_numeric_eq(&numeric_sym(&huge), &huge);
    assert_numeric_eq(&numeric_sym("1.00"), "1");
    for (rows, expected) in SUMS {
        let rows: Vec<_> =
            rows.iter().map(|&(present, text)| sym_row(present, vec![numeric_val(text)])).collect();
        let counted: Vec<_> = rows
            .iter()
            .map(|row| Bool::and(&[&row.present, &row.vals[0].is_null().not()]))
            .collect();
        let total = sum_numerics(rows.iter().map(|row| &row.vals[0]).zip(&counted)).expect("sums");
        assert_eq!(eval_z3_bool(&total.is_null), expected.is_none(), "{rows:?}");
        assert_numeric_eq(&total.val, expected.unwrap_or("0"));
    }
    let rows = [sym_row(true, vec![int_val(Some(1))])];
    assert_invariant_err(&sum_numerics(rows.iter().map(|row| (&row.vals[0], &row.present))));
}

#[test]
fn equality_negation_addition_and_subtraction_follow_postgresql_special_value_rules() {
    assert!(eval_z3_bool(&numeric_sym("1.0").equals(&numeric_sym("1.00"))));
    for (input, expected) in [
        ("-Infinity", "Infinity"),
        ("Infinity", "-Infinity"),
        ("NaN", "NaN"),
        ("0", "0"),
        ("12.5", "-12.5"),
        ("-0.001", "0.001"),
    ] {
        assert_numeric_eq(&numeric_sym(input).negate(), expected);
    }
    for (left, right, sum, difference) in [
        ("1.5", "2.25", "3.75", "-0.75"),
        ("5", "7.5", "12.5", "-2.5"),
        ("1.0", "1", "2", "0"),
        ("Infinity", "1.5", "Infinity", "Infinity"),
        ("Infinity", "1", "Infinity", "Infinity"),
        ("1", "Infinity", "Infinity", "-Infinity"),
        ("Infinity", "Infinity", "Infinity", "NaN"),
        ("-Infinity", "-Infinity", "-Infinity", "NaN"),
        ("Infinity", "-Infinity", "NaN", "Infinity"),
        ("-Infinity", "Infinity", "NaN", "-Infinity"),
        ("NaN", "Infinity", "NaN", "NaN"),
        ("-Infinity", "NaN", "NaN", "NaN"),
        ("NaN", "0", "NaN", "NaN"),
        ("1", "NaN", "NaN", "NaN"),
    ] {
        let (left, right) = (numeric_sym(left), numeric_sym(right));
        assert_numeric_eq(&left.add(&right), sum);
        assert_numeric_eq(&left.sub(&right), difference);
    }
}

#[test]
fn multiplication_follows_postgresql_for_every_pair_of_kinds_signs_and_zero() {
    let values = ["-Infinity", "-2.5", "0", "2.5", "Infinity", "NaN"];
    let products = [
        ["Infinity", "Infinity", "NaN", "-Infinity", "-Infinity", "NaN"],
        ["Infinity", "6.25", "0", "-6.25", "-Infinity", "NaN"],
        ["NaN", "0", "0", "0", "NaN", "NaN"],
        ["-Infinity", "-6.25", "0", "6.25", "Infinity", "NaN"],
        ["-Infinity", "-Infinity", "NaN", "Infinity", "Infinity", "NaN"],
        ["NaN", "NaN", "NaN", "NaN", "NaN", "NaN"],
    ];
    for (left, row) in values.into_iter().zip(products) {
        for (right, product) in values.into_iter().zip(row) {
            let actual = numeric_sym(left).mul(&numeric_sym(right)).expect("short product");
            assert_numeric_eq(&actual, product);
        }
    }
}

#[test]
fn only_products_beyond_postgresql_scale_round_and_never_past_zero() {
    let tiny = |digits: usize| format!("0.{}1", "0".repeat(digits - 1));
    let free = || finite_sym(Real::new_const("free"));
    let product = |left: &SymNumericVal, right: &SymNumericVal| left.mul(right).expect("product");
    for (left, right, exact) in [
        (numeric_sym(&tiny(8_000)), numeric_sym(&tiny(8_383)), true),
        (free(), numeric_sym("12"), true),
        (product(&free(), &free()), numeric_sym("10"), true),
        (free().add(&numeric_sym("1.5")), numeric_sym("2"), true),
        (free(), numeric_sym("1.5"), false),
        (numeric_sym("1.5").negate(), free(), false),
        (free(), free(), false),
    ] {
        let unrounded = Real::mul(&[&left.finite, &right.finite]);
        let digits = (left.digits, right.digits);
        assert_eq!(product(&left, &right).finite == unrounded, exact, "{digits:?}");
    }
    let too_fine = numeric_sym(&tiny(16_383)).mul(&numeric_sym("0.1"));
    assert!(matches!(too_fine, Err(SolverError::Inconclusive { .. })));

    let squared = product(&free(), &free()).finite;
    let opposite = product(&free().negate(), &free()).finite;
    let (free, zero) = (free().finite, real_zero());
    for impossible in [
        squared.lt(&zero),
        Bool::and(&[&free.eq(&zero), &squared.eq(&zero).not()]),
        opposite.eq(squared.unary_minus()).not(),
    ] {
        assert_unsat([rounding_limit_domain(), impossible]);
    }
    let vanishes = Bool::and(&[&free.eq(&zero).not(), &squared.eq(&zero)]);
    assert_eq!(check(&[rounding_limit_domain()], [vanishes]), SatResult::Sat);
}

type SumRow<'a> = (bool, Option<&'a str>);

const SUMS: [(&[SumRow<'_>], Option<&str>); 9] = [
    (&[], None),
    (&[(true, None), (false, Some("5"))], None),
    (&[(true, Some("1.5")), (true, None), (true, Some("1.5")), (false, Some("9"))], Some("3")),
    (&[(true, Some("Infinity")), (true, None), (true, Some("2.5"))], Some("Infinity")),
    (&[(true, Some("-Infinity")), (true, Some("3"))], Some("-Infinity")),
    (&[(true, Some("Infinity")), (true, Some("-Infinity"))], Some("NaN")),
    (&[(true, Some("NaN")), (true, Some("Infinity"))], Some("NaN")),
    (&[(true, Some("NaN")), (true, Some("-Infinity"))], Some("NaN")),
    (&[(true, Some("1")), (false, Some("NaN"))], Some("1")),
];
