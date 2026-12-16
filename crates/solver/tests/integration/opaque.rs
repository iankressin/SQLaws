use std::collections::BTreeSet;

use sqlws_ir::{
    BinaryOp, Catalog, CellValue, ColumnName, JoinKind, RelationalExpression, Row,
    ScalarExpression, SqlType, TableInstance, TableName, UnaryOp, validate_plan,
};

use crate::oracle::{
    DuckDbSession, OracleError, OutputTypeHints, assert_bag_eq, check_schema_and_axioms,
    execute_in_duckdb,
};
use crate::support::assert::{Verifier, verifier};
use crate::support::dsl::{
    agg_count, agg_count_star, agg_sum, aggregate, bin, cell, column_cells, distinct, eq, fk_axiom,
    input_table, inputs, is_not_null, is_null, join, not_null_axiom, not_null_law, opaque_cell,
    project, project_columns, qcol, row, scan, scan_where, table_rows, tables, text_cell,
    typed_null_lit, ucol, unary, unique_axiom, unique_law, uref,
};

const SESSIONS_LEFT_JOIN_SQL: &str = concat!(
    "SELECT s.sid AS sid, a.id AS account, a.owner AS owner ",
    "FROM sessions s LEFT JOIN accounts a ON s.account_id = a.id",
);

const OWNER_GROUPS_SQL: &str =
    "SELECT owner, COUNT(*) AS total_rows, COUNT(owner) AS owners FROM accounts GROUP BY owner";

const MATCHED_TOTALS_SQL: &str = concat!(
    "SELECT SUM(n) AS total, COUNT(owner) AS owners, COUNT(*) AS matched ",
    "FROM accounts WHERE id = owner",
);

const ACCOUNTS_COLUMNS: &str = "id opaque not null, owner opaque, n int not null";

fn accounts_catalog() -> Catalog {
    tables(&[("accounts", ACCOUNTS_COLUMNS)])
}

fn accounts() -> Verifier {
    verifier(accounts_catalog(), 3)
}

fn sessions_and_accounts(account_id_type: &str) -> Verifier {
    let session_columns = format!("sid int not null, account_id {account_id_type}");
    verifier(tables(&[("accounts", ACCOUNTS_COLUMNS), ("sessions", &session_columns)]), 3)
}

fn id_versus_owner(op: BinaryOp) -> ScalarExpression {
    bin(op, ucol("id"), ucol("owner"))
}

fn accounts_where(predicate: ScalarExpression, columns: &[&str]) -> RelationalExpression {
    project_columns(scan_where("accounts", predicate), columns)
}

fn owners() -> RelationalExpression {
    project_columns(scan("accounts", None), &["owner"])
}

fn owner_groups() -> RelationalExpression {
    let counts = vec![agg_count_star("total_rows"), agg_count(uref("owner"), "owners")];
    aggregate(scan("accounts", None), vec![uref("owner")], counts)
}

fn sessions_left_join_accounts() -> RelationalExpression {
    let on = eq(qcol("s", "account_id"), qcol("a", "id"));
    let joined = join(JoinKind::Left, scan("sessions", Some("s")), scan("accounts", Some("a")), on);
    let items = vec![
        (qcol("s", "sid"), "sid"),
        (qcol("a", "id"), "account"),
        (qcol("a", "owner"), "owner"),
    ];
    project(joined, items)
}

fn is_synthetic_token(value: &CellValue) -> bool {
    matches!(value, CellValue::Opaque(label) if label.starts_with('v'))
}

#[test]
fn opaque_comparisons_with_a_null_operand_never_pass_a_filter() {
    let law = not_null_law("owner");
    for op in [BinaryOp::Eq, BinaryOp::Neq] {
        accounts().proves(&accounts_where(id_versus_owner(op), &["owner"]), &law);
    }
    let negated = unary(UnaryOp::Not, id_versus_owner(BinaryOp::Eq));
    accounts().proves(&accounts_where(negated, &["owner"]), &law);
}

#[test]
fn opaque_equality_keeps_duplicate_rows_whose_tokens_match() {
    let plan = accounts_where(id_versus_owner(BinaryOp::Eq), &["id", "owner"]);
    let law = unique_law(&["id"], false);
    let sql = "SELECT id, owner FROM accounts WHERE id = owner";
    let cx = accounts().violates(&plan, &law, sql);
    assert!(cx.output.rows.len() >= 2, "bag semantics keep duplicate rows: {cx:?}");
    let ids = column_cells(&cx.output, "id");
    assert_eq!(ids, column_cells(&cx.output, "owner"), "{cx:?}");
    assert!(ids.iter().all(is_synthetic_token), "{cx:?}");

    accounts().with(vec![unique_axiom("accounts", &["id"], false)]).proves(&plan, &law);
}

#[test]
fn opaque_inequality_keeps_only_rows_with_two_distinct_tokens() {
    let plan = accounts_where(id_versus_owner(BinaryOp::Neq), &["id", "owner", "n"]);
    let sql = "SELECT id, owner, n FROM accounts WHERE id <> owner";
    let cx = accounts().violates(&plan, &unique_law(&["n"], false), sql);
    assert!(cx.output.rows.len() >= 2, "{cx:?}");
    for (id, owner) in column_cells(&cx.output, "id").iter().zip(&column_cells(&cx.output, "owner"))
    {
        assert!(is_synthetic_token(id) && is_synthetic_token(owner), "{cx:?}");
        assert_ne!(id, owner, "{cx:?}");
    }
}

#[test]
fn opaque_null_checks_are_two_valued_and_typed_nulls_project_as_null() {
    let law = not_null_law("owner");
    let missing = accounts_where(is_null(ucol("owner")), &["owner"]);
    let sql = "SELECT owner FROM accounts WHERE owner IS NULL";
    let cx = accounts().violates(&missing, &law, sql);
    assert!(!cx.output.rows.is_empty(), "{cx:?}");
    assert!(column_cells(&cx.output, "owner").iter().all(CellValue::is_null), "{cx:?}");

    accounts().proves(&accounts_where(is_not_null(ucol("owner")), &["owner"]), &law);

    let typed_null =
        project(scan("accounts", None), vec![(typed_null_lit(SqlType::Opaque), "owner")]);
    let sql = "SELECT CAST(NULL AS VARCHAR) AS owner FROM accounts";
    let cx = accounts().violates(&typed_null, &law, sql);
    assert!(column_cells(&cx.output, "owner").iter().all(CellValue::is_null), "{cx:?}");
}

#[test]
fn left_join_on_an_opaque_key_pads_unmatched_sessions_until_a_foreign_key_holds() {
    let plan = sessions_left_join_accounts();
    let law = not_null_law("account");
    let cx = sessions_and_accounts("opaque not null").violates(&plan, &law, SESSIONS_LEFT_JOIN_SQL);
    assert!(column_cells(&cx.output, "account").iter().any(CellValue::is_null), "{cx:?}");

    let fk = fk_axiom("sessions", "account_id", "accounts", "id");
    sessions_and_accounts("opaque not null").with(vec![fk.clone()]).proves(&plan, &law);

    let optional = sessions_and_accounts("opaque").with(vec![fk.clone()]);
    let cx = optional.violates(&plan, &law, SESSIONS_LEFT_JOIN_SQL);
    let sessions = input_table(&cx, "sessions");
    assert!(column_cells(sessions, "account_id").iter().any(CellValue::is_null), "{cx:?}");

    let axioms = vec![fk, not_null_axiom("sessions", "account_id")];
    sessions_and_accounts("opaque").with(axioms).proves(&plan, &law);
}

#[test]
fn left_join_fans_out_on_duplicate_opaque_keys_until_the_key_is_unique() {
    let plan = sessions_left_join_accounts();
    let law = unique_law(&["sid"], false);
    let session_key = unique_axiom("sessions", &["sid"], false);
    let fan_out = sessions_and_accounts("opaque not null").with(vec![session_key.clone()]);
    let cx = fan_out.violates(&plan, &law, SESSIONS_LEFT_JOIN_SQL);
    let accounts = input_table(&cx, "accounts");
    assert_eq!(accounts.rows.len(), 2, "{cx:?}");
    assert!(is_synthetic_token(cell(accounts, 0, "id")), "{cx:?}");
    assert_eq!(cell(accounts, 0, "id"), cell(accounts, 1, "id"), "{cx:?}");

    let axioms = vec![session_key, unique_axiom("accounts", &["id"], true)];
    sessions_and_accounts("opaque not null").with(axioms).proves(&plan, &law);
}

#[test]
fn group_by_an_opaque_column_forms_one_null_group_with_zero_counted_tokens() {
    for nulls_distinct in [false, true] {
        accounts().proves(&owner_groups(), &unique_law(&["owner"], nulls_distinct));
    }
    let cx = accounts().violates(&owner_groups(), &not_null_law("owner"), OWNER_GROUPS_SQL);
    let owners = column_cells(&cx.output, "owner");
    let null_group = owners.iter().position(CellValue::is_null).expect("a NULL owner group");
    assert_eq!(cell(&cx.output, null_group, "owners"), &CellValue::Int(0), "{cx:?}");
    assert_ne!(cell(&cx.output, null_group, "total_rows"), &CellValue::Int(0), "{cx:?}");
}

#[test]
fn duplicate_opaque_tokens_break_unique_until_distinct_collapses_them() {
    let sql = "SELECT owner FROM accounts";
    let cx = accounts().violates(&owners(), &unique_law(&["owner"], true), sql);
    let tokens: Vec<CellValue> =
        column_cells(&cx.output, "owner").into_iter().filter(|value| !value.is_null()).collect();
    assert!(tokens.iter().all(is_synthetic_token), "{cx:?}");
    assert!(tokens.iter().collect::<BTreeSet<_>>().len() < tokens.len(), "{cx:?}");

    for nulls_distinct in [false, true] {
        accounts().proves(&distinct(owners()), &unique_law(&["owner"], nulls_distinct));
    }
    let sql = "SELECT DISTINCT owner FROM accounts";
    let cx = accounts().violates(&distinct(owners()), &not_null_law("owner"), sql);
    assert_eq!(cx.output.rows, vec![row([CellValue::Null])], "{cx:?}");
}

#[test]
fn opaque_column_axioms_prove_not_null_and_unique_in_their_nulls_distinct_mode() {
    let nulls_equal = unique_law(&["owner"], false);
    let nulls_apart = unique_law(&["owner"], true);
    let lenient = accounts().with(vec![unique_axiom("accounts", &["owner"], true)]);
    lenient.proves(&owners(), &nulls_apart);
    let sql = "SELECT owner FROM accounts";
    let cx = lenient.violates(&owners(), &nulls_equal, sql);
    let null_owners = column_cells(&cx.output, "owner").into_iter().filter(CellValue::is_null);
    assert!(null_owners.count() >= 2, "only NULL owners may repeat: {cx:?}");
    for law in [nulls_equal, nulls_apart] {
        accounts().with(vec![unique_axiom("accounts", &["owner"], false)]).proves(&owners(), &law);
    }

    let law = not_null_law("owner");
    let cx = accounts().violates(&owners(), &law, sql);
    assert!(column_cells(&cx.output, "owner").iter().any(CellValue::is_null), "{cx:?}");
    accounts().with(vec![not_null_axiom("accounts", "owner")]).proves(&owners(), &law);
}

#[test]
fn ungrouped_aggregate_over_no_matching_opaque_rows_sums_to_null_and_counts_zero() {
    let totals = vec![
        agg_sum(uref("n"), "total"),
        agg_count(uref("owner"), "owners"),
        agg_count_star("matched"),
    ];
    let plan = aggregate(scan_where("accounts", id_versus_owner(BinaryOp::Eq)), Vec::new(), totals);
    let cx = accounts().violates(&plan, &not_null_law("total"), MATCHED_TOTALS_SQL);
    let zero = || CellValue::Int(0);
    assert_eq!(cx.output.rows, vec![row([CellValue::Null, zero(), zero()])], "{cx:?}");

    accounts().proves(&plan, &not_null_law("owners"));
}

fn account(id: &str, owner: Option<&str>, n: i128) -> Row {
    row([opaque_cell(id), owner.map_or(CellValue::Null, opaque_cell), CellValue::Int(n)])
}

fn sample_accounts() -> TableInstance {
    table_rows(
        &["id", "owner", "n"],
        vec![
            account("v0", Some("v1"), 1),
            account("v0", Some("v1"), 1),
            account("v1", None, 2),
            account("v2", None, 2),
            account("v3", Some("v0"), 3),
        ],
    )
}

fn run_with_schema_hints(
    plan: &RelationalExpression,
    sql: &str,
    accounts: TableInstance,
) -> TableInstance {
    let cat = accounts_catalog();
    let output = validate_plan(&cat, plan).expect("opaque plan validates");
    let hints = OutputTypeHints::from_schema(&output);
    let mut session = DuckDbSession::open().expect("DuckDB session opens");
    session
        .execute_one_with_hints(sql, &cat, &inputs([("accounts", accounts)]), &hints)
        .unwrap_or_else(|err| panic!("DuckDB failed for `{sql}`: {err:?}"))
}

#[test]
fn duckdb_groups_and_deduplicates_opaque_tokens_with_bag_semantics() {
    let grouped = run_with_schema_hints(&owner_groups(), OWNER_GROUPS_SQL, sample_accounts());
    let group = |owner: CellValue, total: i128, counted: i128| {
        row([owner, CellValue::Int(total), CellValue::Int(counted)])
    };
    let expected = table_rows(
        &["owner", "total_rows", "owners"],
        vec![
            group(opaque_cell("v1"), 2, 2),
            group(CellValue::Null, 2, 0),
            group(opaque_cell("v0"), 1, 1),
        ],
    );
    assert_eq!(assert_bag_eq(&expected, &grouped), Ok(()));

    let sql = "SELECT DISTINCT owner FROM accounts";
    let deduplicated = run_with_schema_hints(&distinct(owners()), sql, sample_accounts());
    let expected = table_rows(
        &["owner"],
        vec![row([opaque_cell("v1")]), row([CellValue::Null]), row([opaque_cell("v0")])],
    );
    assert_eq!(assert_bag_eq(&expected, &deduplicated), Ok(()));

    let empty = table_rows(&["id", "owner", "n"], Vec::new());
    let no_groups = run_with_schema_hints(&owner_groups(), OWNER_GROUPS_SQL, empty);
    let expected = table_rows(&["owner", "total_rows", "owners"], Vec::new());
    assert_eq!(assert_bag_eq(&expected, &no_groups), Ok(()));
}

#[test]
fn duckdb_decodes_varchar_outputs_as_opaque_only_under_an_opaque_hint() {
    let one_account = || table_rows(&["id", "owner", "n"], vec![account("v0", None, 1)]);
    let sql = "SELECT id FROM accounts";
    let untyped =
        execute_in_duckdb(sql, &accounts_catalog(), &inputs([("accounts", one_account())]))
            .unwrap_or_else(|err| panic!("DuckDB failed for `{sql}`: {err:?}"));
    assert_eq!(untyped.rows, vec![row([text_cell("v0")])]);

    let ids = project_columns(scan("accounts", None), &["id"]);
    let hinted = run_with_schema_hints(&ids, sql, one_account());
    assert_eq!(hinted.rows, vec![row([opaque_cell("v0")])]);
}

#[test]
fn oracle_checks_opaque_foreign_keys_and_cell_types() {
    let fk = fk_axiom("sessions", "account_id", "accounts", "id");
    let verification =
        sessions_and_accounts("opaque").with(vec![fk.clone()]).spec(&not_null_law("account"));
    let session_rows = |account_id: CellValue| {
        table_rows(&["sid", "account_id"], vec![row([CellValue::Int(1), account_id])])
    };
    let dataset = |account_id: CellValue| {
        inputs([("accounts", sample_accounts()), ("sessions", session_rows(account_id))])
    };

    for valid in [opaque_cell("v3"), CellValue::Null] {
        assert_eq!(check_schema_and_axioms(&verification, &dataset(valid)), Ok(()));
    }
    let Err(OracleError::AxiomViolated { axiom }) =
        check_schema_and_axioms(&verification, &dataset(opaque_cell("v9")))
    else {
        panic!("a dangling opaque child key must violate the foreign key");
    };
    assert_eq!(*axiom, fk);

    let text_key = text_cell("v3");
    assert_eq!(
        check_schema_and_axioms(&verification, &dataset(text_key.clone())),
        Err(OracleError::CellTypeMismatch {
            table: TableName::public("sessions"),
            column: ColumnName::new("account_id"),
            expected: SqlType::Opaque,
            actual: text_key,
        })
    );
}
