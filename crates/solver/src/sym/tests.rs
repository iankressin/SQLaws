use std::collections::BTreeSet;

use sqlws_ir::{
    ColumnName, ColumnRef, Date, RelationName, SqlType, TableName, TableQualifier, Timestamp,
};
use z3::ast::{Bool, Int};

use crate::error::SolverError;
use crate::test_support::TriBool::{False, True, Unknown};
use crate::test_support::{
    ALL_SQL_TYPES, TriBool, assert_invariant_err, assert_numeric_eq, assert_sym_bool, assert_unsat,
    bool_val, civil_date, civil_timestamp, col_meta, col_meta_qualified, date_val, eval_z3_bool,
    eval_z3_int, int_val, mk_bool, mk_int, opaque_val, sym_row, sym_table, sym_table_with_scopes,
    text_val, timestamp_val, timestamptz_val,
};

use super::{SymBool, SymInt, SymTable, SymVal};

fn assert_null_of_type(ty: SqlType) {
    let null = SymVal::null_of_type(ty);
    assert_eq!(null.sql_type(), ty);
    match null {
        SymVal::Int(sym)
        | SymVal::Text(sym)
        | SymVal::Date(sym)
        | SymVal::Timestamp(sym)
        | SymVal::TimestampTz(sym)
        | SymVal::Opaque(sym) => {
            assert!(eval_z3_bool(&sym.is_null));
            assert_eq!(eval_z3_int(&sym.val), 0);
        }
        SymVal::Bool(sym) => {
            assert!(eval_z3_bool(&sym.is_null));
            assert!(!eval_z3_bool(&sym.val));
        }
        SymVal::Numeric(sym) => {
            assert!(eval_z3_bool(&sym.is_null));
            assert_numeric_eq(&sym.val, "0");
        }
    }
}

#[test]
fn values_report_type_and_nullness_and_typed_nulls_expose_only_their_own_accessors() {
    for ty in ALL_SQL_TYPES {
        assert_null_of_type(ty);
        let null = SymVal::null_of_type(ty);
        let int_encoded_orderable = ty.is_orderable() && ty != SqlType::Numeric;
        assert_eq!(null.as_int_orderable().is_ok(), int_encoded_orderable, "{ty}");
        assert_eq!(null.as_int().is_ok(), ty == SqlType::Int, "{ty}");
        assert_eq!(null.as_bool().is_ok(), ty == SqlType::Bool, "{ty}");
        assert_eq!(null.as_numeric().is_ok(), ty == SqlType::Numeric, "{ty}");
        assert_eq!(null.is_numeric(), ty == SqlType::Numeric, "{ty}");
        let promotable = matches!(ty, SqlType::Int | SqlType::Numeric);
        assert_eq!(null.to_numeric().is_ok(), promotable, "{ty}");
    }
    for (value, ty) in [
        (int_val(Some(42)), SqlType::Int),
        (bool_val(Some(true)), SqlType::Bool),
        (text_val(Some(7)), SqlType::Text),
        (opaque_val(Some(3)), SqlType::Opaque),
    ] {
        assert!(!eval_z3_bool(value.is_null()), "{ty}");
        assert_eq!(value.sql_type(), ty);
    }
    assert!(eval_z3_bool(opaque_val(None).is_null()));
}

const KLEENE_INPUTS: [(bool, bool, TriBool); 4] =
    [(false, true, True), (false, false, False), (true, false, Unknown), (true, true, Unknown)];

fn expected_not(input: TriBool) -> TriBool {
    match input {
        True => False,
        False => True,
        Unknown => Unknown,
    }
}

#[test]
fn is_true_is_false_and_kleene_truth_tables() {
    assert_sym_bool(&SymBool::null(), Unknown, &"SymBool::null()");
    for (is_null, val, kind) in KLEENE_INPUTS {
        let lhs = mk_bool(is_null, val);
        assert_eq!(eval_z3_bool(&lhs.is_true()), kind == True);
        assert_eq!(eval_z3_bool(&lhs.is_false()), kind == False);
        let negated = lhs.kleene_not();
        assert_sym_bool(&negated, expected_not(kind), &("NOT", kind));
        assert_eq!(eval_z3_bool(&negated.val), !val);
        for (r_null, r_val, r_kind) in KLEENE_INPUTS {
            let rhs = mk_bool(r_null, r_val);
            let and = (lhs.kleene_and(&rhs), kind.min(r_kind), "AND");
            let or = (lhs.kleene_or(&rhs), kind.max(r_kind), "OR");
            for (result, expected, op) in [and, or] {
                assert_sym_bool(&result, expected, &(kind, op, r_kind));
                assert_eq!(eval_z3_bool(&result.val), expected == True, "{kind:?} {op} {r_kind:?}");
            }
        }
    }
}

/// Per type: a value, a different value, a NULL and a second NULL.
fn equality_samples() -> [[SymVal; 4]; 7] {
    let int = |is_null, val| SymVal::Int(mk_int(is_null, val));
    let text = |is_null, val| SymVal::Text(mk_int(is_null, val));
    let boolean = |is_null, val| SymVal::Bool(mk_bool(is_null, val));
    let (day, noon) = (civil_date(2026, 11, 1), civil_timestamp(2026, 11, 1, 12));
    let (ts, tz) = (timestamp_val, timestamptz_val);
    [
        [int(false, 5), int(false, 6), int(true, 5), int(true, 99)],
        [boolean(false, true), boolean(false, false), boolean(true, true), boolean(true, false)],
        [text(false, 1), text(false, 2), text(true, 1), text(true, 7)],
        [date_val(Some(day)), date_val(Some(Date::INFINITY)), date_val(None), date_val(None)],
        [ts(Some(noon)), ts(Some(Timestamp::NEG_INFINITY)), ts(None), ts(None)],
        [tz(Some(Timestamp::INFINITY)), tz(Some(Timestamp::NEG_INFINITY)), tz(None), tz(None)],
        [opaque_val(Some(3)), opaque_val(Some(4)), opaque_val(None), opaque_val(None)],
    ]
}

/// Pairs of values of different types, most of them sharing their raw integer encoding.
fn mismatched_pairs() -> [(SymVal, SymVal); 10] {
    let epoch = civil_timestamp(2000, 1, 1, 0);
    let epoch_date = || date_val(Some(civil_date(2000, 1, 1)));
    let (epoch_timestamp, epoch_instant) =
        (timestamp_val(Some(epoch)), timestamptz_val(Some(epoch)));
    [
        (int_val(Some(5)), bool_val(Some(true))),
        (int_val(Some(5)), text_val(Some(1))),
        (bool_val(Some(true)), text_val(Some(1))),
        (epoch_date(), epoch_timestamp.clone()),
        (epoch_timestamp.clone(), epoch_instant.clone()),
        (epoch_instant, epoch_date()),
        (epoch_date(), int_val(Some(0))),
        (text_val(Some(0)), epoch_timestamp),
        (opaque_val(Some(3)), text_val(Some(3))),
        (opaque_val(Some(3)), int_val(Some(3))),
    ]
}

fn assert_equalities(lhs: &SymVal, rhs: &SymVal, sql_eq: TriBool, not_distinct: bool) {
    let row = (lhs, rhs);
    assert_sym_bool(&lhs.sql_eq(rhs).expect("same type"), sql_eq, &row);
    let non_null_equal = lhs.eq_non_null(rhs).expect("same type");
    assert_eq!(eval_z3_bool(&non_null_equal), sql_eq == True, "{row:?}");
    let indistinct = lhs.is_not_distinct_from(rhs).expect("same type");
    assert_eq!(eval_z3_bool(&indistinct), not_distinct, "{row:?}");
}

#[test]
fn equality_operations_handle_values_nulls_and_type_mismatches() {
    for [value, different, null, other_null] in equality_samples() {
        assert_equalities(&value, &value, True, true);
        assert_equalities(&value, &different, False, false);
        assert_equalities(&value, &null, Unknown, false);
        assert_equalities(&null, &value, Unknown, false);
        assert_equalities(&null, &other_null, Unknown, true);
    }
    for (first, second) in mismatched_pairs() {
        for (lhs, rhs) in [(&first, &second), (&second, &first)] {
            assert_invariant_err(&lhs.is_not_distinct_from(rhs));
            assert_invariant_err(&lhs.eq_non_null(rhs));
            assert_invariant_err(&lhs.sql_eq(rhs));
            assert_invariant_err(&lhs.require_same_type(rhs));
        }
    }
}

#[test]
fn symbolic_identities_hold_for_unconstrained_variables() {
    let a = SymBool { is_null: Bool::new_const("a_null"), val: Bool::new_const("a_val") };
    let b = SymBool { is_null: Bool::new_const("b_null"), val: Bool::new_const("b_val") };
    let lhs = SymVal::Bool(a.kleene_and(&b).kleene_not());
    let rhs = SymVal::Bool(a.kleene_not().kleene_or(&b.kleene_not()));
    let de_morgan = lhs.is_not_distinct_from(&rhs).expect("matching SymBool variants");
    assert_unsat(&[&de_morgan.not()]);
    let x = SymInt { is_null: Bool::new_const("x_null"), val: Int::new_const("x_val") };
    let x = SymVal::Int(x);
    let reflexive = x.is_not_distinct_from(&x).expect("same SymInt");
    assert_unsat(&[&reflexive.not()]);
}

fn uref(column: &str) -> ColumnRef {
    ColumnRef::unqualified(ColumnName::new(column))
}

fn qref(table: impl Into<TableQualifier>, column: &str) -> ColumnRef {
    ColumnRef::qualified(table, ColumnName::new(column))
}

fn assert_resolves(table: &SymTable, cases: &[(ColumnRef, Result<usize, &str>)]) {
    for (column, expected) in cases {
        let resolved = table.resolve(column);
        assert!(matches!(resolved, Ok(_) | Err(SolverError::Ir(_))), "{column:?}: {resolved:?}");
        let resolved = resolved.map_err(|error| error.to_string());
        assert_eq!(resolved, expected.map_err(str::to_owned), "{column:?}");
    }
}

#[test]
fn sym_table_resolve_handles_qualified_unqualified_unknown_and_ambiguous() {
    let users = || TableName::public("users");
    let null_row = [SqlType::Int, SqlType::Text, SqlType::Bool, SqlType::Int]
        .map(SymVal::null_of_type)
        .to_vec();
    let table = sym_table(
        vec![
            col_meta(Some("users"), "id", SqlType::Int),
            col_meta(Some("orders"), "id", SqlType::Text),
            col_meta(Some("users"), "active", SqlType::Bool),
            col_meta(None, "total", SqlType::Int),
        ],
        vec![sym_row(true, null_row)],
    );
    assert_resolves(
        &table,
        &[
            (qref(users(), "id"), Ok(0)),
            (qref(TableName::public("orders"), "id"), Ok(1)),
            (uref("active"), Ok(2)),
            (uref("total"), Ok(3)),
            (qref(TableName::public("other"), "id"), Err("unknown column `public.other.id`")),
            (qref(users(), "total"), Err("unknown column `public.users.total`")),
            (uref("missing"), Err("unknown column `missing`")),
            (uref("id"), Err("ambiguous column `id`")),
        ],
    );
    let id_twice = [SqlType::Int, SqlType::Text].map(|ty| col_meta(Some("users"), "id", ty));
    let duplicated = sym_table(id_twice.to_vec(), Vec::new());
    assert_resolves(&duplicated, &[(qref(users(), "id"), Err("ambiguous column `id`"))]);
}

#[test]
fn sym_table_resolve_checks_table_qualifier_ambiguity_and_scopes_before_column_lookup() {
    let (s1, s2) = (TableName::qualified("s1", "orders"), TableName::qualified("s2", "orders"));
    let s1_column = |name| col_meta_qualified(Some(s1.qualifier()), name, SqlType::Int);
    let s2_id = col_meta_qualified(Some(s2.qualifier()), "id", SqlType::Int);
    let ambiguous = Err("ambiguous table reference `orders`");
    let two_schemas = sym_table(vec![s1_column("id"), s1_column("only_s1"), s2_id], Vec::new());
    assert_resolves(
        &two_schemas,
        &[
            (qref(s1.clone(), "only_s1"), Ok(1)),
            (qref(s2.clone(), "id"), Ok(2)),
            (uref("only_s1"), Ok(1)),
            (qref(RelationName::new("orders"), "only_s1"), ambiguous),
            (qref(RelationName::new("ghost"), "id"), Err("unknown column `ghost.id`")),
        ],
    );
    let scopes = BTreeSet::from([s1.qualifier(), s2.qualifier()]);
    let with_empty_s2_scope = sym_table_with_scopes(vec![s1_column("only_s1")], scopes, Vec::new());
    assert_resolves(
        &with_empty_s2_scope,
        &[
            (qref(s1, "only_s1"), Ok(0)),
            (uref("only_s1"), Ok(0)),
            (qref(RelationName::new("orders"), "only_s1"), ambiguous),
            (qref(s2, "only_s1"), Err("unknown column `s2.orders.only_s1`")),
        ],
    );
}
