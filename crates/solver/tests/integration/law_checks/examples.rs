use std::collections::{BTreeMap, BTreeSet};
use std::slice;

use sqlws_ir::{
    AggOp, BinaryOp, Catalog, CellValue, Claim, ClaimLabel, ClaimResult, ColumnName, LawName,
    Message, Outcome, Probe, RelationalExpression, ScalarExpression, SchemaName, SqlType,
    TableInstance, TableName, VerificationSpec,
};
use sqlws_laws::{
    Call, Example, ExampleTable, Form, Forms, Param, Params, Site, Value, World, as_axiom, bind,
    examples, forms, holds, names, params,
};
use sqlws_solver::verify;

use super::duck::{duckdb_judges, probe_row_counts};
use super::pin::{largest_table, pin_dataset};
use crate::fuzz::sql_render::render_sql;
use crate::oracle::{DuckDbSession, OracleError, OutputTypeHints, assert_bag_eq};
use crate::support::dsl::{agg_item, bin, int_lit, not_null_law, proj_item, scan, ucol};
use crate::support::host::CatalogHost;

type Dataset = BTreeMap<TableName, TableInstance>;

pub(super) fn forms_of(forms: Forms) -> Vec<Form> {
    [Form::Law, Form::Axiom].into_iter().filter(|form| forms.has(*form)).collect()
}

pub(super) fn call_in(form: Form, call: &Call, subject: &TableName) -> Call {
    match form {
        Form::Law => call.clone(),
        Form::Axiom => as_axiom(call, subject)
            .unwrap_or_else(|err| panic!("{call:?} must turn into an axiom on {subject}: {err:?}")),
    }
}

fn law_examples(law: &LawName) -> Vec<Example> {
    examples(law).unwrap_or_else(|err| panic!("`{law}` must list its examples: {err:?}"))
}

#[test]
fn every_example_agrees_in_holds_duckdb_and_solver() {
    let mut session = DuckDbSession::open().expect("DuckDB must open in memory");
    for law in names() {
        let entry_forms = forms(&law).unwrap_or_else(|err| panic!("`{law}` has forms: {err:?}"));
        for example in law_examples(&law) {
            check_example(&mut session, entry_forms, &example);
        }
    }
}

#[test]
fn duckdb_cannot_load_some_violation_of_a_law_it_cannot_judge() {
    let mut session = DuckDbSession::open().expect("DuckDB must open in memory");
    for law in names().into_iter().filter(|law| !duckdb_judges(law)) {
        let mut violations = law_examples(&law).into_iter().filter(|example| !example.holds);
        let refused = violations.any(|example| {
            let loaded =
                session.execute_one("SELECT 1 AS one", &example.catalog(), &example.dataset());
            matches!(loaded, Err(OracleError::UnrepresentableInDuckDb { .. }))
        });
        assert!(refused, "DuckDB loads every violation of `{law}`, so it can judge the law");
    }
}

fn check_example(session: &mut DuckDbSession, entry_forms: Forms, example: &Example) {
    let catalog = example.catalog();
    let dataset = example.dataset();
    let claim = claim_in_every_form(&catalog, &dataset, entry_forms, example);
    if duckdb_judges(example.call.law()) {
        check_duckdb(session, &catalog, &claim, example);
    } else {
        assert!(
            example.query.is_none(),
            "{}: DuckDB cannot judge `{}`, so nothing would check the query's rows",
            example.name,
            example.call.law(),
        );
    }
    check_solver(&catalog, &dataset, &claim, example);
}

fn check_duckdb(session: &mut DuckDbSession, catalog: &Catalog, claim: &Claim, example: &Example) {
    let dataset = example.dataset();
    if let Err(err) = subject_is_the_query_output(session, catalog, &dataset, example) {
        panic!(
            "{}: the subject must hold the rows DuckDB returns for the query: {err}",
            example.name
        );
    }
    let counts = probe_row_counts(session, catalog, claim, slice::from_ref(&dataset));
    let [counts] = counts.as_slice() else {
        panic!("{}: one dataset gives one list of counts, got {counts:?}", example.name);
    };
    assert_eq!(
        counts.iter().all(|count| *count == 0),
        example.holds,
        "{}: DuckDB counts {counts:?} for `{}`",
        example.name,
        claim.label.text,
    );
}

fn subject_is_the_query_output(
    session: &mut DuckDbSession,
    catalog: &Catalog,
    dataset: &Dataset,
    example: &Example,
) -> Result<(), OracleError> {
    let Some(plan) = &example.query else {
        return Ok(());
    };
    let subject = example.site_subject(catalog).unwrap_or_else(|err| {
        panic!("{}: the query must validate over the catalog: {err:?}", example.name)
    });
    let hints = OutputTypeHints::from_schema(subject.columns());
    let output = session.execute_one_with_hints(&render_sql(plan), catalog, dataset, &hints)?;
    let Some(subject_rows) = dataset.get(&example.subject) else {
        panic!("{}: the dataset lacks the subject {}", example.name, example.subject);
    };
    assert_bag_eq(subject_rows, &output)
}

fn claim_in_every_form(
    catalog: &Catalog,
    dataset: &Dataset,
    entry_forms: Forms,
    example: &Example,
) -> Claim {
    let host = CatalogHost { catalog };
    let subject = example.site_subject(catalog).unwrap_or_else(|err| {
        panic!("{}: the subject must validate over the catalog: {err:?}", example.name)
    });
    let world = World::new(&dataset[&example.subject], dataset);
    let claims: Vec<Claim> = example
        .forms(entry_forms)
        .into_iter()
        .map(|form| {
            let site = Site { subject: &subject, host: &host, form };
            let call = call_in(form, &example.call, &example.subject);
            let verdict = holds(&call, &site, &world);
            assert_eq!(verdict, Ok(example.holds), "{}: holds in {form} form", example.name);
            bound_claim(&call, &site, example)
        })
        .collect();
    let [first, others @ ..] = claims.as_slice() else {
        panic!("{}: the law must have a form", example.name);
    };
    for other in others {
        assert_eq!(
            other.probes, first.probes,
            "{}: the forms must give equal probes",
            example.name
        );
    }
    first.clone()
}

fn bound_claim(call: &Call, site: &Site<'_>, example: &Example) -> Claim {
    let claims = bind(call, site)
        .unwrap_or_else(|err| panic!("{}: {call:?} must bind: {err:?}", example.name));
    let [claim] = claims.as_slice() else {
        panic!("{}: one call must give one claim, got {claims:#?}", example.name);
    };
    let on = match site.form {
        Form::Law => None,
        Form::Axiom => Some(example.subject.clone()),
    };
    assert_eq!(claim.label.law, *call.law(), "{}: the label names the law", example.name);
    assert_eq!(claim.label.on, on, "{}: `on` in {} form", example.name, site.form);
    assert_eq!(claim.label.part_of, None, "{}: a law is part of nothing", example.name);
    claim.clone()
}

fn check_solver(catalog: &Catalog, dataset: &Dataset, claim: &Claim, example: &Example) {
    let axioms = pin_dataset(catalog, dataset);
    let max_bound = largest_table(dataset);
    let plan = example.query.clone().unwrap_or_else(|| RelationalExpression::Scan {
        table: example.subject.clone(),
        alias: None,
    });
    let solve = |law: &Claim| {
        let spec = VerificationSpec {
            catalog: catalog.clone(),
            axioms: axioms.clone(),
            laws: vec![law.clone()],
            max_bound,
        };
        solved(&plan, &spec, example)
    };
    let outcome = solve(claim);
    if !example.holds {
        assert_inputs_are_the_dataset(outcome, dataset, example);
        return;
    }
    let proven_at_max = matches!(&outcome, Outcome::Proven { bound, .. } if *bound == max_bound);
    assert!(
        proven_at_max,
        "{}: the solver must prove `{}`: {outcome:#?}",
        example.name, claim.label.text
    );
    let pins_admit_the_dataset = solve(&count_of_subject(&example.subject));
    assert_inputs_are_the_dataset(pins_admit_the_dataset, dataset, example);
}

fn solved(plan: &RelationalExpression, spec: &VerificationSpec, example: &Example) -> Outcome {
    let results = verify(plan, spec)
        .unwrap_or_else(|err| panic!("{}: verify must succeed: {err:?}", example.name));
    let [ClaimResult { outcome, .. }] = results.as_slice() else {
        panic!("{}: one law claim gives one result, got {results:#?}", example.name);
    };
    outcome.clone()
}

fn count_of_subject(subject: &TableName) -> Claim {
    let rows = RelationalExpression::Aggregate {
        input: Box::new(RelationalExpression::Scan { table: subject.clone(), alias: None }),
        group_by: Vec::new(),
        aggregates: vec![agg_item(AggOp::count_star(), "n")],
    };
    let label = ClaimLabel {
        law: LawName::new("count"),
        text: format!("count({subject})"),
        part_of: None,
        on: None,
    };
    Claim { label, probes: vec![Probe { rows, says: Message(Vec::new()) }] }
}

fn assert_inputs_are_the_dataset(outcome: Outcome, dataset: &Dataset, example: &Example) {
    let Outcome::Violated { counterexample, .. } = outcome else {
        panic!("{}: the solver must find the dataset, got {outcome:#?}", example.name);
    };
    for (table, expected) in dataset {
        let actual = counterexample.inputs.get(table).unwrap_or_else(|| {
            panic!("{}: the counterexample lacks {table}: {counterexample:#?}", example.name)
        });
        assert_bag_eq(expected, actual).unwrap_or_else(|err| {
            panic!("{}: {table} is not the dataset's: {err:?}", example.name)
        });
    }
}

#[test]
fn every_law_has_the_three_kinds_of_example() {
    for law in names() {
        let law_params = params(&law).unwrap_or_else(|err| panic!("`{law}` has params: {err:?}"));
        let examples = law_examples(&law);
        assert!(examples.iter().any(has_an_empty_table), "`{law}` needs an empty table");
        assert!(examples.iter().any(has_duplicate_rows), "`{law}` needs duplicate rows");
        assert!(
            examples.iter().any(|example| reads_a_null_cell(&law_params, example)),
            "`{law}` needs a NULL in a column it reads",
        );
    }
}

fn has_an_empty_table(example: &Example) -> bool {
    example.tables.iter().any(|table| table.rows.is_empty())
}

fn has_duplicate_rows(example: &Example) -> bool {
    example
        .tables
        .iter()
        .any(|table| table.rows.iter().collect::<BTreeSet<_>>().len() < table.rows.len())
}

fn reads_a_null_cell(law_params: &Params, example: &Example) -> bool {
    law_params
        .positional
        .iter()
        .chain(law_params.options)
        .flat_map(|param| read_columns(param, example))
        .any(|(table, column)| has_a_null(example, &table, &column))
}

fn read_columns(param: &Param, example: &Example) -> Vec<(TableName, ColumnName)> {
    let call = &example.call;
    match param {
        Param::Column(field) | Param::Columns(field) => subject_columns(call.get(field))
            .into_iter()
            .map(|column| (example.subject.clone(), column))
            .collect(),
        Param::TableColumn { table, schema, column } => {
            table_column(call, table, schema, column).into_iter().collect()
        }
        Param::Arrow(left, right) | Param::OptionalArrow(left, right) => {
            [*left, *right].iter().flat_map(|side| read_columns(side, example)).collect()
        }
        Param::Table { .. } | Param::Flag(_) | Param::KeyMap(_) => Vec::new(),
    }
}

fn subject_columns(value: Option<&Value>) -> Vec<ColumnName> {
    match value {
        Some(Value::Column(column)) => vec![column.clone()],
        Some(Value::Columns(columns)) => columns.clone(),
        None | Some(Value::Table(_) | Value::Schema(_) | Value::Flag(_) | Value::Pairs(_)) => {
            Vec::new()
        }
    }
}

fn table_column(
    call: &Call,
    table: &str,
    schema: &str,
    column: &str,
) -> Option<(TableName, ColumnName)> {
    let Some(Value::Table(table)) = call.get(table) else {
        return None;
    };
    let Some(Value::Column(column)) = call.get(column) else {
        return None;
    };
    let schema = if let Some(Value::Schema(schema)) = call.get(schema) {
        schema.clone()
    } else {
        SchemaName::public()
    };
    Some((TableName::new(schema, table.clone()), column.clone()))
}

fn has_a_null(example: &Example, table: &TableName, column: &ColumnName) -> bool {
    let Some(rows) = example.tables.iter().find(|candidate| candidate.name == *table) else {
        return false;
    };
    column_cells(rows, column).any(CellValue::is_null)
}

fn column_cells<'a>(
    table: &'a ExampleTable,
    column: &ColumnName,
) -> impl Iterator<Item = &'a CellValue> {
    let index = table.columns.iter().position(|candidate| candidate.name == *column);
    table.rows.iter().filter_map(move |row| index.and_then(|index| row.cells.get(index)))
}

#[test]
fn every_option_is_set_by_some_example() {
    for law in names() {
        let options =
            params(&law).unwrap_or_else(|err| panic!("`{law}` has params: {err:?}")).options;
        let examples = law_examples(&law);
        for option in options {
            assert!(
                examples.iter().any(|example| sets(&example.call, option)),
                "no example of `{law}` sets {option:?}",
            );
        }
    }
}

fn sets(call: &Call, param: &Param) -> bool {
    match param {
        Param::Flag(field) => call.get(field) == Some(&Value::Flag(true)),
        Param::Column(field) => call.get(field).is_some(),
        Param::Columns(field) => {
            matches!(call.get(field), Some(Value::Columns(columns)) if !columns.is_empty())
        }
        Param::KeyMap(field) => {
            matches!(call.get(field), Some(Value::Pairs(pairs)) if !pairs.is_empty())
        }
        Param::Table { table, .. } => call.get(table).is_some(),
        Param::TableColumn { table, column, .. } => {
            call.get(table).is_some() && call.get(column).is_some()
        }
        Param::Arrow(left, right) | Param::OptionalArrow(left, right) => {
            sets(call, left) && sets(call, right)
        }
    }
}

pub(super) fn query_example(
    t_rows: Vec<Vec<CellValue>>,
    condition: ScalarExpression,
    out_rows: Vec<Vec<CellValue>>,
    holds: bool,
) -> Example {
    let t = ExampleTable::public("t", &[("a", SqlType::Int), ("b", SqlType::Int)], t_rows);
    let out = ExampleTable::public("out", &[("a", SqlType::Int)], out_rows);
    let query = RelationalExpression::Project {
        input: Box::new(RelationalExpression::Filter {
            input: Box::new(scan("t", Some("t"))),
            predicate: condition,
        }),
        items: vec![proj_item(ucol("a"), "a")],
    };
    Example {
        name: "query_example",
        subject: out.name.clone(),
        tables: vec![t, out],
        query: Some(query),
        call: not_null_law("a"),
        holds,
    }
}

fn int_row(a: Option<i128>, b: Option<i128>) -> Vec<CellValue> {
    [a, b].into_iter().map(|cell| cell.map_or(CellValue::Null, CellValue::Int)).collect()
}

fn a_row(a: i128) -> Vec<CellValue> {
    vec![CellValue::Int(a)]
}

#[test]
fn query_rows_must_match_duckdb() {
    let mut session = DuckDbSession::open().expect("DuckDB must open in memory");
    let a_is_one = || bin(BinaryOp::Eq, ucol("a"), int_lit(1));
    let t_rows = || {
        vec![
            int_row(Some(1), Some(0)),
            int_row(Some(1), Some(0)),
            int_row(None, Some(0)),
            int_row(Some(2), None),
        ]
    };
    let cases = [
        (t_rows(), vec![a_row(1), a_row(1)], true),
        (t_rows(), vec![a_row(1), a_row(1), a_row(1)], false),
        (t_rows(), vec![a_row(1)], false),
        (Vec::new(), Vec::new(), true),
        (Vec::new(), vec![a_row(1)], false),
    ];
    for (t, out, matches) in cases {
        let example = query_example(t, a_is_one(), out, true);
        let (catalog, dataset) = (example.catalog(), example.dataset());
        let checked = subject_is_the_query_output(&mut session, &catalog, &dataset, &example);
        let as_expected = if matches {
            checked.is_ok()
        } else {
            matches!(checked, Err(OracleError::OutputBagMismatch { .. }))
        };
        assert!(as_expected, "{dataset:?}: {checked:?}");
        if matches {
            check_example(&mut session, Forms::Both, &example);
        }
    }
}

#[test]
fn query_example_that_fails_gives_its_dataset() {
    let mut session = DuckDbSession::open().expect("DuckDB must open in memory");
    let t = vec![int_row(Some(1), Some(1)), int_row(None, Some(1)), int_row(Some(2), Some(0))];
    let out = vec![a_row(1), vec![CellValue::Null]];
    let b_is_one = bin(BinaryOp::Eq, ucol("b"), int_lit(1));
    let example = query_example(t, b_is_one, out, false);
    assert_eq!(example.forms(Forms::Both), [Form::Law]);
    check_example(&mut session, Forms::Both, &example);
}
