use std::collections::BTreeSet;

use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, Counterexample, JoinKind, RelationalExpression,
    ScalarExpression, SqlType, TableInstance, TableName, TableSchema, UnaryOp, validate_plan,
};
use sqlws_laws::Call;

use crate::oracle::{
    DuckDbSession, OracleError, OutputTypeHints, assert_bag_eq, check_schema_and_axioms,
    execute_in_duckdb,
};
use crate::support::assert::{assert_proven, expect_violated_oracle_ok};
use crate::support::case::CallSpec;
use crate::support::dsl::{
    agg_item, bin, catalog, cell, fk_axiom, inputs, not_null_axiom, not_null_col, not_null_law,
    null_col, opaque_cell, proj_item, qcol, row, scan, spec, table_rows, table_schema,
    typed_null_lit, ucol, unary, unique_axiom, unique_law, uref,
};

const SESSIONS_LEFT_JOIN_SQL: &str = concat!(
    "SELECT s.sid AS sid, a.id AS account, a.owner AS owner ",
    "FROM sessions s LEFT JOIN accounts a ON s.account_id = a.id",
);

const OWNER_GROUPS_SQL: &str = concat!(
    "SELECT owner, COUNT(*) AS total_rows, COUNT(owner) AS owners ",
    "FROM accounts GROUP BY owner",
);

const MATCHED_TOTALS_SQL: &str = concat!(
    "SELECT SUM(n) AS total, COUNT(owner) AS owners, COUNT(*) AS matched ",
    "FROM accounts WHERE id = owner",
);

fn accounts_schema() -> (TableName, TableSchema) {
    table_schema(
        "accounts",
        vec![
            not_null_col("id", SqlType::Opaque),
            null_col("owner", SqlType::Opaque),
            not_null_col("n", SqlType::Int),
        ],
    )
}

fn accounts_catalog() -> Catalog {
    catalog(vec![accounts_schema()])
}

fn accounts_sessions_catalog(account_id_nullable: bool) -> Catalog {
    let account_id = if account_id_nullable {
        null_col("account_id", SqlType::Opaque)
    } else {
        not_null_col("account_id", SqlType::Opaque)
    };
    catalog(vec![
        accounts_schema(),
        table_schema("sessions", vec![not_null_col("sid", SqlType::Int), account_id]),
    ])
}

fn project(input: RelationalExpression, columns: &[&str]) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(input),
        items: columns.iter().map(|&column| proj_item(ucol(column), column)).collect(),
    }
}

fn filter_accounts(predicate: ScalarExpression) -> RelationalExpression {
    RelationalExpression::Filter { input: Box::new(scan("accounts", None)), predicate }
}

fn id_versus_owner(op: BinaryOp) -> ScalarExpression {
    bin(op, ucol("id"), ucol("owner"))
}

fn owners() -> RelationalExpression {
    project(scan("accounts", None), &["owner"])
}

fn owner_groups() -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(scan("accounts", None)),
        group_by: vec![uref("owner")],
        aggregates: vec![
            agg_item(AggOp::count_star(), "total_rows"),
            agg_item(AggOp::of(AggFunc::Count, uref("owner")), "owners"),
        ],
    }
}

fn sessions_left_join_accounts() -> RelationalExpression {
    let joined = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("sessions", Some("s"))),
        right: Box::new(scan("accounts", Some("a"))),
        on: bin(BinaryOp::Eq, qcol("s", "account_id"), qcol("a", "id")),
    };
    RelationalExpression::Project {
        input: Box::new(joined),
        items: vec![
            proj_item(qcol("s", "sid"), "sid"),
            proj_item(qcol("a", "id"), "account"),
            proj_item(qcol("a", "owner"), "owner"),
        ],
    }
}

fn accounts_spec(axioms: Vec<Call>, law: &Call) -> CallSpec {
    spec(accounts_catalog(), axioms, vec![law.clone()], 3)
}

fn column_cells(table: &TableInstance, column: &str) -> Vec<CellValue> {
    (0..table.rows.len()).map(|idx| cell(table, idx, column).clone()).collect()
}

fn output_cells(cx: &Counterexample, column: &str) -> Vec<CellValue> {
    column_cells(&cx.output, column)
}

fn opaque_label(value: &CellValue) -> Option<&str> {
    match value {
        CellValue::Opaque(label) => Some(label),
        CellValue::Null
        | CellValue::Int(_)
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::Timestamp(_)
        | CellValue::TimestampTz(_)
        | CellValue::Numeric(_) => None,
    }
}

fn is_synthetic_token(value: &CellValue) -> bool {
    opaque_label(value).is_some_and(|label| label.starts_with('v'))
}

#[test]
fn opaque_comparisons_with_a_null_operand_never_pass_a_filter() {
    let law = not_null_law("owner");
    for op in [BinaryOp::Eq, BinaryOp::Neq] {
        let plan = project(filter_accounts(id_versus_owner(op)), &["owner"]);
        assert_proven(&plan, &accounts_spec(Vec::new(), &law), &law, 3);
    }
    let negated = unary(UnaryOp::Not, id_versus_owner(BinaryOp::Eq));
    let plan = project(filter_accounts(negated), &["owner"]);
    assert_proven(&plan, &accounts_spec(Vec::new(), &law), &law, 3);
}

#[test]
fn opaque_equality_keeps_duplicate_rows_whose_tokens_match() {
    let plan = project(filter_accounts(id_versus_owner(BinaryOp::Eq)), &["id", "owner"]);
    let law = unique_law(&["id"], false);
    let sql = "SELECT id, owner FROM accounts WHERE id = owner";
    let cx = expect_violated_oracle_ok(&plan, &accounts_spec(Vec::new(), &law), &law, sql);
    assert!(cx.output.rows.len() >= 2, "bag semantics keep duplicate rows: {cx:?}");
    let ids = output_cells(&cx, "id");
    assert_eq!(ids, output_cells(&cx, "owner"), "{cx:?}");
    assert!(ids.iter().all(is_synthetic_token), "{cx:?}");

    let keyed = accounts_spec(vec![unique_axiom("accounts", &["id"], false)], &law);
    assert_proven(&plan, &keyed, &law, 3);
}

#[test]
fn opaque_inequality_keeps_only_rows_with_two_distinct_tokens() {
    let plan = project(filter_accounts(id_versus_owner(BinaryOp::Neq)), &["id", "owner", "n"]);
    let law = unique_law(&["n"], false);
    let sql = "SELECT id, owner, n FROM accounts WHERE id <> owner";
    let cx = expect_violated_oracle_ok(&plan, &accounts_spec(Vec::new(), &law), &law, sql);
    assert!(cx.output.rows.len() >= 2, "{cx:?}");
    for (id, owner) in output_cells(&cx, "id").iter().zip(&output_cells(&cx, "owner")) {
        assert!(is_synthetic_token(id) && is_synthetic_token(owner), "{cx:?}");
        assert_ne!(id, owner, "{cx:?}");
    }
}

#[test]
fn opaque_null_checks_are_two_valued_and_typed_nulls_project_as_null() {
    let law = not_null_law("owner");
    let missing = project(filter_accounts(unary(UnaryOp::IsNull, ucol("owner"))), &["owner"]);
    let sql = "SELECT owner FROM accounts WHERE owner IS NULL";
    let cx = expect_violated_oracle_ok(&missing, &accounts_spec(Vec::new(), &law), &law, sql);
    assert!(!cx.output.rows.is_empty(), "{cx:?}");
    assert!(output_cells(&cx, "owner").iter().all(CellValue::is_null), "{cx:?}");

    let present = project(filter_accounts(unary(UnaryOp::IsNotNull, ucol("owner"))), &["owner"]);
    assert_proven(&present, &accounts_spec(Vec::new(), &law), &law, 3);

    let typed_null = RelationalExpression::Project {
        input: Box::new(scan("accounts", None)),
        items: vec![proj_item(typed_null_lit(SqlType::Opaque), "owner")],
    };
    let sql = "SELECT CAST(NULL AS VARCHAR) AS owner FROM accounts";
    let cx = expect_violated_oracle_ok(&typed_null, &accounts_spec(Vec::new(), &law), &law, sql);
    assert!(output_cells(&cx, "owner").iter().all(CellValue::is_null), "{cx:?}");
}

#[test]
fn left_join_on_an_opaque_key_pads_unmatched_sessions_until_a_foreign_key_holds() {
    let plan = sessions_left_join_accounts();
    let law = not_null_law("account");
    let unconstrained = spec(accounts_sessions_catalog(false), Vec::new(), vec![law.clone()], 3);
    let cx = expect_violated_oracle_ok(&plan, &unconstrained, &law, SESSIONS_LEFT_JOIN_SQL);
    assert!(output_cells(&cx, "account").iter().any(CellValue::is_null), "{cx:?}");

    let fk = fk_axiom("sessions", "account_id", "accounts", "id");
    let required = spec(accounts_sessions_catalog(false), vec![fk.clone()], vec![law.clone()], 3);
    assert_proven(&plan, &required, &law, 3);

    let optional = spec(accounts_sessions_catalog(true), vec![fk.clone()], vec![law.clone()], 3);
    let cx = expect_violated_oracle_ok(&plan, &optional, &law, SESSIONS_LEFT_JOIN_SQL);
    let sessions = &cx.inputs[&TableName::public("sessions")];
    assert!(column_cells(sessions, "account_id").iter().any(CellValue::is_null), "{cx:?}");

    let axioms = vec![fk, not_null_axiom("sessions", "account_id")];
    let constrained = spec(accounts_sessions_catalog(true), axioms, vec![law.clone()], 3);
    assert_proven(&plan, &constrained, &law, 3);
}

#[test]
fn left_join_fans_out_on_duplicate_opaque_keys_until_the_key_is_unique() {
    let plan = sessions_left_join_accounts();
    let law = unique_law(&["sid"], false);
    let session_key = unique_axiom("sessions", &["sid"], false);
    let fan_out =
        spec(accounts_sessions_catalog(false), vec![session_key.clone()], vec![law.clone()], 3);
    let cx = expect_violated_oracle_ok(&plan, &fan_out, &law, SESSIONS_LEFT_JOIN_SQL);
    let accounts = &cx.inputs[&TableName::public("accounts")];
    assert_eq!(accounts.rows.len(), 2, "{cx:?}");
    assert!(is_synthetic_token(cell(accounts, 0, "id")), "{cx:?}");
    assert_eq!(cell(accounts, 0, "id"), cell(accounts, 1, "id"), "{cx:?}");

    let axioms = vec![session_key, unique_axiom("accounts", &["id"], true)];
    let keyed = spec(accounts_sessions_catalog(false), axioms, vec![law.clone()], 3);
    assert_proven(&plan, &keyed, &law, 3);
}

#[test]
fn group_by_an_opaque_column_forms_one_null_group_with_zero_counted_tokens() {
    let plan = owner_groups();
    for nulls_distinct in [false, true] {
        let law = unique_law(&["owner"], nulls_distinct);
        assert_proven(&plan, &accounts_spec(Vec::new(), &law), &law, 3);
    }
    let law = not_null_law("owner");
    let cx =
        expect_violated_oracle_ok(&plan, &accounts_spec(Vec::new(), &law), &law, OWNER_GROUPS_SQL);
    let owners = output_cells(&cx, "owner");
    let null_group = owners.iter().position(CellValue::is_null).expect("a NULL owner group");
    assert_eq!(cell(&cx.output, null_group, "owners"), &CellValue::Int(0), "{cx:?}");
    assert_ne!(cell(&cx.output, null_group, "total_rows"), &CellValue::Int(0), "{cx:?}");
}

#[test]
fn duplicate_opaque_tokens_break_unique_until_distinct_collapses_them() {
    let law = unique_law(&["owner"], true);
    let sql = "SELECT owner FROM accounts";
    let cx = expect_violated_oracle_ok(&owners(), &accounts_spec(Vec::new(), &law), &law, sql);
    let tokens: Vec<CellValue> =
        output_cells(&cx, "owner").into_iter().filter(|value| !value.is_null()).collect();
    assert!(tokens.iter().all(is_synthetic_token), "{cx:?}");
    assert!(tokens.iter().collect::<BTreeSet<_>>().len() < tokens.len(), "{cx:?}");

    let distinct = RelationalExpression::Distinct { input: Box::new(owners()) };
    for nulls_distinct in [false, true] {
        let law = unique_law(&["owner"], nulls_distinct);
        assert_proven(&distinct, &accounts_spec(Vec::new(), &law), &law, 3);
    }
    let law = not_null_law("owner");
    let sql = "SELECT DISTINCT owner FROM accounts";
    let cx = expect_violated_oracle_ok(&distinct, &accounts_spec(Vec::new(), &law), &law, sql);
    assert_eq!(cx.output.rows, vec![row([CellValue::Null])], "{cx:?}");
}

#[test]
fn unique_axioms_on_an_opaque_column_follow_their_nulls_distinct_mode() {
    let nulls_equal = unique_law(&["owner"], false);
    let nulls_apart = unique_law(&["owner"], true);
    let lenient = || vec![unique_axiom("accounts", &["owner"], true)];
    assert_proven(&owners(), &accounts_spec(lenient(), &nulls_apart), &nulls_apart, 3);

    let sql = "SELECT owner FROM accounts";
    let lenient_spec = accounts_spec(lenient(), &nulls_equal);
    let cx = expect_violated_oracle_ok(&owners(), &lenient_spec, &nulls_equal, sql);
    let null_owners = output_cells(&cx, "owner").into_iter().filter(CellValue::is_null).count();
    assert!(null_owners >= 2, "only NULL owners may repeat: {cx:?}");

    for law in [nulls_equal, nulls_apart] {
        let strict = accounts_spec(vec![unique_axiom("accounts", &["owner"], false)], &law);
        assert_proven(&owners(), &strict, &law, 3);
    }
}

#[test]
fn not_null_axiom_on_an_opaque_column_proves_its_not_null_law() {
    let law = not_null_law("owner");
    let sql = "SELECT owner FROM accounts";
    let cx = expect_violated_oracle_ok(&owners(), &accounts_spec(Vec::new(), &law), &law, sql);
    assert!(output_cells(&cx, "owner").iter().any(CellValue::is_null), "{cx:?}");

    let constrained = accounts_spec(vec![not_null_axiom("accounts", "owner")], &law);
    assert_proven(&owners(), &constrained, &law, 3);
}

#[test]
fn ungrouped_aggregate_over_no_matching_opaque_rows_sums_to_null_and_counts_zero() {
    let plan = RelationalExpression::Aggregate {
        input: Box::new(filter_accounts(id_versus_owner(BinaryOp::Eq))),
        group_by: Vec::new(),
        aggregates: vec![
            agg_item(AggOp::of(AggFunc::Sum, uref("n")), "total"),
            agg_item(AggOp::of(AggFunc::Count, uref("owner")), "owners"),
            agg_item(AggOp::count_star(), "matched"),
        ],
    };
    let law = not_null_law("total");
    let cx = expect_violated_oracle_ok(
        &plan,
        &accounts_spec(Vec::new(), &law),
        &law,
        MATCHED_TOTALS_SQL,
    );
    let zero = || CellValue::Int(0);
    assert_eq!(cx.output.rows, vec![row([CellValue::Null, zero(), zero()])], "{cx:?}");

    let counted = not_null_law("owners");
    assert_proven(&plan, &accounts_spec(Vec::new(), &counted), &counted, 3);
}

fn account(id: &str, owner: Option<&str>, n: i128) -> sqlws_ir::Row {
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

    let distinct = RelationalExpression::Distinct { input: Box::new(owners()) };
    let sql = "SELECT DISTINCT owner FROM accounts";
    let deduplicated = run_with_schema_hints(&distinct, sql, sample_accounts());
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
    assert_eq!(untyped.rows, vec![row([CellValue::Text(String::from("v0"))])]);

    let hinted =
        run_with_schema_hints(&project(scan("accounts", None), &["id"]), sql, one_account());
    assert_eq!(hinted.rows, vec![row([opaque_cell("v0")])]);
}

#[test]
fn oracle_checks_opaque_foreign_keys_and_cell_types() {
    let fk = fk_axiom("sessions", "account_id", "accounts", "id");
    let law = not_null_law("account");
    let verification = spec(accounts_sessions_catalog(true), vec![fk.clone()], vec![law], 3);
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

    let text_key = CellValue::Text(String::from("v3"));
    assert_eq!(
        check_schema_and_axioms(&verification, &dataset(text_key.clone())),
        Err(OracleError::CellTypeMismatch {
            table: TableName::public("sessions"),
            column: sqlws_ir::ColumnName::new("account_id"),
            expected: SqlType::Opaque,
            actual: text_key,
        })
    );
}
