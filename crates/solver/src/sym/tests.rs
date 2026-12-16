use std::collections::BTreeSet;

use sqlws_ir::{ColumnName, ColumnRef, Date, RelationName, SqlType, TableName, Timestamp};
use z3::ast::{Bool, Int};
use z3::{Config, SatResult, Solver, with_z3_config};

use crate::error::SolverError;
use crate::test_support::{
    assert_invariant_err, assert_numeric_eq, civil_date, civil_timestamp, col_meta,
    col_meta_qualified, date_val, eval_z3_bool, eval_z3_int, int_val, mk_bool, mk_int, opaque_val,
    sym_row, sym_table, sym_table_with_scopes, text_val, timestamp_val, timestamptz_val,
};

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

use super::{SymBool, SymInt, SymVal};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TriBool {
    True,
    False,
    Unknown,
}

const KLEENE_INPUTS: [(bool, bool, TriBool); 4] = [
    (false, true, TriBool::True),
    (false, false, TriBool::False),
    (true, false, TriBool::Unknown),
    (true, true, TriBool::Unknown),
];

fn expected_and(lhs: TriBool, rhs: TriBool) -> TriBool {
    match (lhs, rhs) {
        (TriBool::False, TriBool::True | TriBool::False | TriBool::Unknown)
        | (TriBool::True | TriBool::Unknown, TriBool::False) => TriBool::False,
        (TriBool::True, TriBool::True) => TriBool::True,
        (TriBool::True, TriBool::Unknown)
        | (TriBool::Unknown, TriBool::True | TriBool::Unknown) => TriBool::Unknown,
    }
}

fn expected_or(lhs: TriBool, rhs: TriBool) -> TriBool {
    match (lhs, rhs) {
        (TriBool::True, TriBool::True | TriBool::False | TriBool::Unknown)
        | (TriBool::False | TriBool::Unknown, TriBool::True) => TriBool::True,
        (TriBool::False, TriBool::False) => TriBool::False,
        (TriBool::False, TriBool::Unknown)
        | (TriBool::Unknown, TriBool::False | TriBool::Unknown) => TriBool::Unknown,
    }
}

fn expected_not(input: TriBool) -> TriBool {
    match input {
        TriBool::True => TriBool::False,
        TriBool::False => TriBool::True,
        TriBool::Unknown => TriBool::Unknown,
    }
}

fn assert_sym_bool(actual: &SymBool, expected: TriBool) {
    assert_eq!(eval_z3_bool(&actual.is_null), expected == TriBool::Unknown);
    assert_eq!(eval_z3_bool(&actual.is_true()), expected == TriBool::True);
    assert_eq!(eval_z3_bool(&actual.is_false()), expected == TriBool::False);
    if expected != TriBool::Unknown {
        assert_eq!(eval_z3_bool(&actual.val), expected == TriBool::True);
    }
}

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

fn assert_ir_err(result: &crate::error::Result<usize>) {
    assert!(matches!(result, Err(SolverError::Ir(_))), "{result:?}");
}

#[test]
fn null_of_type_encodes_typed_nulls_with_dummy_values() {
    with_z3_config(&Config::new(), || {
        for ty in ALL_TYPES {
            assert_null_of_type(ty);
        }
    });
}

#[test]
fn orderable_accessor_agrees_with_sql_type_and_int_accessor_stays_int_only() {
    with_z3_config(&Config::new(), || {
        for ty in ALL_TYPES {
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
    });
}

#[test]
fn temporal_equality_handles_nulls_infinities_and_type_mismatches() {
    with_z3_config(&Config::new(), || {
        let day = civil_date(2026, 11, 1);
        let noon = civil_timestamp(2026, 11, 1, 12);
        let same_typed = [
            (
                date_val(Some(day)),
                date_val(Some(day)),
                date_val(Some(Date::INFINITY)),
                date_val(None),
            ),
            (
                timestamp_val(Some(noon)),
                timestamp_val(Some(noon)),
                timestamp_val(Some(Timestamp::NEG_INFINITY)),
                timestamp_val(None),
            ),
            (
                timestamptz_val(Some(Timestamp::INFINITY)),
                timestamptz_val(Some(Timestamp::INFINITY)),
                timestamptz_val(Some(Timestamp::NEG_INFINITY)),
                timestamptz_val(None),
            ),
        ];
        for (value, equal, different, null) in &same_typed {
            assert!(eval_z3_bool(&value.eq_non_null(equal).expect("same type")));
            assert!(!eval_z3_bool(&value.eq_non_null(different).expect("same type")));
            assert!(!eval_z3_bool(&value.eq_non_null(null).expect("same type")));
            assert!(eval_z3_bool(&null.is_not_distinct_from(null).expect("same type")));
            assert!(!eval_z3_bool(&value.is_not_distinct_from(null).expect("same type")));
            assert!(eval_z3_bool(&value.sql_eq(null).expect("same type").is_null));
        }

        let epoch_date = date_val(Some(civil_date(2000, 1, 1)));
        let epoch_timestamp = timestamp_val(Some(civil_timestamp(2000, 1, 1, 0)));
        let epoch_instant = timestamptz_val(Some(civil_timestamp(2000, 1, 1, 0)));
        let zero_int = int_val(Some(0));
        let zero_text = text_val(Some(0));
        for (lhs, rhs) in [
            (&epoch_date, &epoch_timestamp),
            (&epoch_timestamp, &epoch_instant),
            (&epoch_instant, &epoch_date),
            (&epoch_date, &zero_int),
            (&zero_text, &epoch_timestamp),
        ] {
            assert_invariant_err(&lhs.is_not_distinct_from(rhs));
            assert_invariant_err(&lhs.eq_non_null(rhs));
            assert_invariant_err(&rhs.sql_eq(lhs));
            assert_invariant_err(&lhs.require_same_type(rhs));
        }
    });
}

#[test]
fn opaque_equality_is_identity_with_null_semantics_and_never_matches_text() {
    with_z3_config(&Config::new(), || {
        let token = opaque_val(Some(3));
        let same_token = opaque_val(Some(3));
        let other_token = opaque_val(Some(4));
        let missing = opaque_val(None);
        assert_eq!(token.sql_type(), SqlType::Opaque);
        assert!(!eval_z3_bool(token.is_null()));
        assert!(eval_z3_bool(missing.is_null()));

        assert!(eval_z3_bool(&token.eq_non_null(&same_token).expect("same type")));
        assert!(!eval_z3_bool(&token.eq_non_null(&other_token).expect("same type")));
        assert!(!eval_z3_bool(&token.eq_non_null(&missing).expect("same type")));
        assert!(!eval_z3_bool(&missing.eq_non_null(&missing).expect("same type")));
        assert!(eval_z3_bool(&missing.is_not_distinct_from(&missing).expect("same type")));
        assert!(!eval_z3_bool(&token.is_not_distinct_from(&missing).expect("same type")));
        assert!(eval_z3_bool(&token.is_not_distinct_from(&same_token).expect("same type")));
        assert!(eval_z3_bool(&token.sql_eq(&missing).expect("same type").is_null));

        let same_id_text = text_val(Some(3));
        let same_id_int = int_val(Some(3));
        for rhs in [&same_id_text, &same_id_int] {
            assert_invariant_err(&token.is_not_distinct_from(rhs));
            assert_invariant_err(&token.eq_non_null(rhs));
            assert_invariant_err(&rhs.sql_eq(&token));
            assert_invariant_err(&token.require_same_type(rhs));
        }
    });
}

#[test]
fn is_null_and_sql_type_cover_all_variants() {
    with_z3_config(&Config::new(), || {
        let non_null_int = SymVal::Int(SymInt::non_null(Int::from_i64(42)));
        let non_null_bool = SymVal::Bool(SymBool::non_null(Bool::from_bool(true)));
        let non_null_text = SymVal::Text(SymInt::non_null(Int::from_i64(7)));

        assert!(!eval_z3_bool(non_null_int.is_null()));
        assert!(!eval_z3_bool(non_null_bool.is_null()));
        assert!(!eval_z3_bool(non_null_text.is_null()));

        assert!(eval_z3_bool(SymVal::null_of_type(SqlType::Int).is_null()));
        assert!(eval_z3_bool(SymVal::null_of_type(SqlType::Bool).is_null()));
        assert!(eval_z3_bool(SymVal::null_of_type(SqlType::Text).is_null()));

        assert_eq!(non_null_int.sql_type(), SqlType::Int);
        assert_eq!(non_null_bool.sql_type(), SqlType::Bool);
        assert_eq!(non_null_text.sql_type(), SqlType::Text);
    });
}

#[test]
fn is_true_is_false_and_kleene_truth_tables() {
    with_z3_config(&Config::new(), || {
        for (is_null, val, kind) in KLEENE_INPUTS {
            let sym = mk_bool(is_null, val);
            assert_eq!(eval_z3_bool(&sym.is_true()), kind == TriBool::True);
            assert_eq!(eval_z3_bool(&sym.is_false()), kind == TriBool::False);
            let negated = sym.kleene_not();
            assert_sym_bool(&negated, expected_not(kind));
            assert_eq!(eval_z3_bool(&negated.val), !val);
        }
        assert_sym_bool(&SymBool::null(), TriBool::Unknown);

        for (l_null, l_val, l_kind) in KLEENE_INPUTS {
            for (r_null, r_val, r_kind) in KLEENE_INPUTS {
                let lhs = mk_bool(l_null, l_val);
                let rhs = mk_bool(r_null, r_val);

                let and_res = lhs.kleene_and(&rhs);
                assert_sym_bool(&and_res, expected_and(l_kind, r_kind));
                assert_eq!(
                    eval_z3_bool(&and_res.val),
                    expected_and(l_kind, r_kind) == TriBool::True
                );

                let or_res = lhs.kleene_or(&rhs);
                assert_sym_bool(&or_res, expected_or(l_kind, r_kind));
                assert_eq!(eval_z3_bool(&or_res.val), expected_or(l_kind, r_kind) == TriBool::True);
            }
        }
    });
}

#[test]
fn equality_operations_handle_nulls_non_nulls_and_mismatches() {
    with_z3_config(&Config::new(), || {
        let int_five = SymVal::Int(mk_int(false, 5));
        let int_six = SymVal::Int(mk_int(false, 6));
        let int_null_a = SymVal::Int(mk_int(true, 5));
        let int_null_b = SymVal::Int(mk_int(true, 99));
        let bool_true = SymVal::Bool(mk_bool(false, true));
        let bool_false = SymVal::Bool(mk_bool(false, false));
        let bool_null_a = SymVal::Bool(mk_bool(true, true));
        let bool_null_b = SymVal::Bool(mk_bool(true, false));
        let text_one = SymVal::Text(mk_int(false, 1));
        let text_two = SymVal::Text(mk_int(false, 2));
        let text_null_a = SymVal::Text(mk_int(true, 1));
        let text_null_b = SymVal::Text(mk_int(true, 7));

        let indf_cases = [
            (&int_null_a, &int_null_b, true),
            (&bool_null_a, &bool_null_b, true),
            (&text_null_a, &text_null_b, true),
            (&int_null_a, &int_five, false),
            (&int_five, &int_null_a, false),
            (&bool_null_a, &bool_true, false),
            (&text_null_a, &text_one, false),
            (&int_five, &int_five, true),
            (&int_five, &int_six, false),
            (&bool_true, &bool_true, true),
            (&bool_true, &bool_false, false),
            (&text_one, &text_one, true),
            (&text_one, &text_two, false),
        ];
        for (lhs, rhs, expected) in indf_cases {
            let res = lhs.is_not_distinct_from(rhs).expect("same-typed comparison");
            assert_eq!(eval_z3_bool(&res), expected);
        }

        let eq_non_null_cases = [
            (&int_five, &int_five, true),
            (&int_five, &int_six, false),
            (&int_five, &int_null_a, false),
            (&int_null_a, &int_null_b, false),
            (&bool_true, &bool_true, true),
            (&text_one, &text_one, true),
            (&text_one, &text_null_a, false),
        ];
        for (lhs, rhs, expected) in eq_non_null_cases {
            let res = lhs.eq_non_null(rhs).expect("same-typed comparison");
            assert_eq!(eval_z3_bool(&res), expected);
        }

        for (lhs, rhs) in [
            (&int_five, &bool_true),
            (&bool_true, &int_five),
            (&int_five, &text_one),
            (&text_one, &int_five),
            (&bool_true, &text_one),
            (&text_one, &bool_true),
        ] {
            assert_invariant_err(&lhs.is_not_distinct_from(rhs));
            assert_invariant_err(&lhs.eq_non_null(rhs));
            assert_invariant_err(&lhs.sql_eq(rhs));
        }
    });
}

#[test]
fn symbolic_identities_hold_for_unconstrained_variables() {
    with_z3_config(&Config::new(), || {
        let a = SymBool { is_null: Bool::new_const("a_null"), val: Bool::new_const("a_val") };
        let b = SymBool { is_null: Bool::new_const("b_null"), val: Bool::new_const("b_val") };
        let lhs = SymVal::Bool(a.kleene_and(&b).kleene_not());
        let rhs = SymVal::Bool(a.kleene_not().kleene_or(&b.kleene_not()));
        let equiv = lhs.is_not_distinct_from(&rhs).expect("matching SymBool variants");
        let solver = Solver::new();
        solver.assert(equiv.not());
        assert_eq!(solver.check(), SatResult::Unsat);

        let x = SymVal::Int(SymInt {
            is_null: Bool::new_const("x_null"),
            val: Int::new_const("x_val"),
        });
        let reflexive = x.is_not_distinct_from(&x).expect("same SymInt");
        let ref_solver = Solver::new();
        ref_solver.assert(reflexive.not());
        assert_eq!(ref_solver.check(), SatResult::Unsat);
    });
}

#[test]
fn sym_table_resolve_handles_qualified_unqualified_unknown_and_ambiguous() {
    with_z3_config(&Config::new(), || {
        let table = sym_table(
            vec![
                col_meta(Some("users"), "id", SqlType::Int),
                col_meta(Some("orders"), "id", SqlType::Text),
                col_meta(Some("users"), "active", SqlType::Bool),
                col_meta(None, "total", SqlType::Int),
            ],
            vec![sym_row(
                true,
                vec![
                    SymVal::null_of_type(SqlType::Int),
                    SymVal::null_of_type(SqlType::Text),
                    SymVal::null_of_type(SqlType::Bool),
                    SymVal::null_of_type(SqlType::Int),
                ],
            )],
        );

        assert_eq!(
            table.resolve(&ColumnRef::qualified(TableName::public("users"), ColumnName::new("id"))),
            Ok(0)
        );
        assert_eq!(
            table
                .resolve(&ColumnRef::qualified(TableName::public("orders"), ColumnName::new("id"))),
            Ok(1)
        );
        assert_eq!(table.resolve(&ColumnRef::unqualified(ColumnName::new("active"))), Ok(2));
        assert_eq!(table.resolve(&ColumnRef::unqualified(ColumnName::new("total"))), Ok(3));

        assert_ir_err(
            &table
                .resolve(&ColumnRef::qualified(TableName::public("other"), ColumnName::new("id"))),
        );
        assert_ir_err(
            &table.resolve(&ColumnRef::qualified(
                TableName::public("users"),
                ColumnName::new("total"),
            )),
        );
        assert_ir_err(&table.resolve(&ColumnRef::unqualified(ColumnName::new("missing"))));
        assert_ir_err(&table.resolve(&ColumnRef::unqualified(ColumnName::new("id"))));

        let dup_qual = sym_table(
            vec![
                col_meta(Some("users"), "id", SqlType::Int),
                col_meta(Some("users"), "id", SqlType::Text),
            ],
            Vec::new(),
        );
        assert_ir_err(
            &dup_qual
                .resolve(&ColumnRef::qualified(TableName::public("users"), ColumnName::new("id"))),
        );
    });
}

#[test]
fn sym_table_resolve_checks_table_qualifier_ambiguity_before_column_lookup() {
    with_z3_config(&Config::new(), || {
        let s1 = TableName::qualified("s1", "orders");
        let s2 = TableName::qualified("s2", "orders");
        let table = sym_table(
            vec![
                col_meta_qualified(Some(s1.qualifier()), "id", SqlType::Int),
                col_meta_qualified(Some(s1.qualifier()), "only_s1", SqlType::Int),
                col_meta_qualified(Some(s2.qualifier()), "id", SqlType::Int),
            ],
            Vec::new(),
        );

        assert_eq!(table.resolve(&ColumnRef::qualified(s1, ColumnName::new("only_s1"))), Ok(1));
        assert_eq!(table.resolve(&ColumnRef::qualified(s2, ColumnName::new("id"))), Ok(2));
        assert_eq!(table.resolve(&ColumnRef::unqualified(ColumnName::new("only_s1"))), Ok(1));
        assert_eq!(
            table
                .resolve(&ColumnRef::qualified(
                    RelationName::new("orders"),
                    ColumnName::new("only_s1"),
                ))
                .map_err(|error| error.to_string()),
            Err("ambiguous table reference `orders`".to_owned()),
        );
        assert_eq!(
            table
                .resolve(&ColumnRef::qualified(RelationName::new("ghost"), ColumnName::new("id")))
                .map_err(|error| error.to_string()),
            Err("unknown column `ghost.id`".to_owned()),
        );
    });
}

#[test]
fn sym_table_resolve_checks_scopes_including_empty_column_tables() {
    with_z3_config(&Config::new(), || {
        let s1 = TableName::qualified("s1", "orders");
        let s2 = TableName::qualified("s2", "orders");
        let table = sym_table_with_scopes(
            vec![col_meta_qualified(Some(s1.qualifier()), "only_s1", SqlType::Int)],
            BTreeSet::from([s1.qualifier(), s2.qualifier()]),
            Vec::new(),
        );

        assert_eq!(table.resolve(&ColumnRef::qualified(s1, ColumnName::new("only_s1"))), Ok(0));
        assert_eq!(table.resolve(&ColumnRef::unqualified(ColumnName::new("only_s1"))), Ok(0));
        assert_eq!(
            table
                .resolve(&ColumnRef::qualified(
                    RelationName::new("orders"),
                    ColumnName::new("only_s1"),
                ))
                .map_err(|error| error.to_string()),
            Err("ambiguous table reference `orders`".to_owned()),
        );
        assert_eq!(
            table
                .resolve(&ColumnRef::qualified(s2, ColumnName::new("only_s1")))
                .map_err(|error| error.to_string()),
            Err("unknown column `s2.orders.only_s1`".to_owned()),
        );
    });
}
