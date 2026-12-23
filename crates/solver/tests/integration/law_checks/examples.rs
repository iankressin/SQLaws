use std::slice;

use super::duck::{duckdb_judges, probe_row_counts};
use crate::support::pin::{count_rows, label, largest_table, pin_dataset};
use crate::support::prelude::*;

type TableColumn = (TableName, ColumnName);

pub(super) fn call_in(form: Form, call: &Call, subject: &TableName) -> Call {
    match form {
        Form::Law => call.clone(),
        Form::Axiom => axiom_on(call, subject),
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
fn duckdb_judges_every_law_but_finite_and_cannot_load_some_violation_of_finite() {
    let unjudged: Vec<LawName> = names().into_iter().filter(|law| !duckdb_judges(law)).collect();
    assert_eq!(unjudged, [LawName::new("finite")]);
    let mut session = DuckDbSession::open().expect("DuckDB must open in memory");
    for law in unjudged {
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
    let claim = claim_in_every_form(entry_forms, example);
    let (name, law) = (example.name, example.call.law());
    if duckdb_judges(law) {
        check_duckdb(session, &claim, example);
    } else {
        assert!(example.query.is_none(), "{name}: nothing checks the query rows of `{law}`");
    }
    check_solver(&claim, example);
}

fn validated_subject<'c>(example: &Example, catalog: &'c Catalog) -> Relation<'c> {
    example.site_subject(catalog).unwrap_or_else(|err| {
        panic!("{}: the query must validate over the catalog: {err:?}", example.name)
    })
}

fn check_duckdb(session: &mut DuckDbSession, claim: &Claim, example: &Example) {
    let (catalog, dataset, name) = (example.catalog(), example.dataset(), example.name);
    subject_is_query_output(session, example).unwrap_or_else(|err| {
        panic!("{name}: the subject must hold the query's DuckDB rows: {err}")
    });
    let counts = &probe_row_counts(session, &catalog, claim, slice::from_ref(&dataset))[0];
    let (duckdb_holds, law) = (counts.iter().all(|count| *count == 0), &claim.label.text);
    assert_eq!(duckdb_holds, example.holds, "{name}: DuckDB counts {counts:?} for {law}");
}

fn subject_is_query_output(
    session: &mut DuckDbSession,
    example: &Example,
) -> Result<(), OracleError> {
    let Some(plan) = &example.query else {
        return Ok(());
    };
    let (catalog, dataset) = (example.catalog(), example.dataset());
    let subject = validated_subject(example, &catalog);
    let hints = OutputTypeHints::from_schema(subject.columns());
    let output = session.execute_one_with_hints(&render_sql(plan), &catalog, &dataset, &hints)?;
    assert_bag_eq(&dataset[&example.subject], &output)
}

fn claim_in_every_form(entry_forms: Forms, example: &Example) -> Claim {
    let (catalog, dataset) = (example.catalog(), example.dataset());
    let host = CatalogHost { catalog: &catalog };
    let subject = example.site_subject(&catalog).unwrap_or_else(|err| {
        panic!("{}: the subject must validate over the catalog: {err:?}", example.name)
    });
    let world = World::new(&dataset[&example.subject], &dataset);
    let claim_in = |form: Form| {
        let site = Site { subject: &subject, host: &host, form };
        let call = call_in(form, &example.call, &example.subject);
        let verdict = holds(&call, &site, &world);
        assert_eq!(verdict, Ok(example.holds), "{}: holds in {form} form", example.name);
        bound_claim(&call, &site, example)
    };
    let claims: Vec<Claim> = example.forms(entry_forms).into_iter().map(claim_in).collect();
    let [first, others @ ..] = claims.as_slice() else {
        panic!("{}: the law must have a form", example.name);
    };
    for other in others {
        assert_eq!(other.probes, first.probes, "{}: forms give equal probes", example.name);
    }
    first.clone()
}

fn bound_claim(call: &Call, site: &Site<'_>, example: &Example) -> Claim {
    let claims = bind(call, site)
        .unwrap_or_else(|err| panic!("{}: {call:?} must bind: {err:?}", example.name));
    let [claim] = claims.as_slice() else {
        panic!("{}: one call must give one claim, got {claims:#?}", example.name);
    };
    let on = (site.form == Form::Axiom).then(|| example.subject.clone());
    assert_eq!(claim.label.law, *call.law(), "{}: the label names the law", example.name);
    assert_eq!(claim.label.on, on, "{}: `on` in {} form", example.name, site.form);
    assert_eq!(claim.label.part_of, None, "{}: a law is part of nothing", example.name);
    claim.clone()
}

pub(super) fn check_solver(claim: &Claim, example: &Example) {
    let (catalog, dataset) = (example.catalog(), example.dataset());
    let (axioms, max_bound) = (pin_dataset(&catalog, &dataset), largest_table(&dataset));
    let plan = example.query.clone().unwrap_or_else(|| scan_table(&example.subject));
    let outcome = claim_outcome(&plan, &catalog, &axioms, claim, max_bound);
    if !example.holds {
        assert_inputs_are_the_dataset(outcome, &dataset, example);
        return;
    }
    let (name, law) = (example.name, &claim.label.text);
    let proven = violation_up_to(outcome.clone(), max_bound).is_none();
    assert!(proven, "{name}: the solver must prove {law}: {outcome:#?}");
    let rows = count_rows(scan_table(&example.subject));
    let label = label("count", format!("count({})", example.subject), None);
    let counted =
        Claim { label, prerequisite: None, probes: vec![Probe { rows, says: Message(vec![]) }] };
    let counted = claim_outcome(&plan, &catalog, &axioms, &counted, max_bound);
    assert_inputs_are_the_dataset(counted, &dataset, example);
}

fn assert_inputs_are_the_dataset(outcome: Outcome, dataset: &Dataset, example: &Example) {
    let Outcome::Violated { counterexample, .. } = outcome else {
        panic!("{}: the solver must find the dataset, got {outcome:#?}", example.name);
    };
    let name = example.name;
    for (table, expected) in dataset {
        let actual = counterexample.inputs.get(table);
        let actual = actual.unwrap_or_else(|| panic!("{name}: no {table} in {counterexample:#?}"));
        assert_bag_eq(expected, actual)
            .unwrap_or_else(|err| panic!("{name}: {table} differs: {err:?}"));
    }
}

#[test]
fn every_law_has_the_three_kinds_of_example_and_sets_every_option() {
    for law in names() {
        let law_params = params(&law).unwrap_or_else(|err| panic!("`{law}` has params: {err:?}"));
        let examples = law_examples(&law);
        for option in law_params.options {
            let set = examples.iter().any(|example| sets(&example.call, option));
            assert!(set, "no example of `{law}` sets {option:?}");
        }
        let tables = || examples.iter().flat_map(|example| &example.tables);
        assert!(tables().any(|table| table.rows.is_empty()), "`{law}` needs an empty table");
        let duplicated = |rows: &[Row]| rows.iter().collect::<BTreeSet<_>>().len() < rows.len();
        assert!(tables().any(|table| duplicated(&table.rows)), "`{law}` needs duplicate rows");
        let reads_null = examples.iter().any(|example| reads_a_null_cell(&law_params, example));
        assert!(reads_null, "`{law}` needs a NULL in a column it reads");
    }
}

fn reads_a_null_cell(law_params: &Params, example: &Example) -> bool {
    if law_params.positional.is_empty() && law_params.options.is_empty() {
        return input_columns(example)
            .into_iter()
            .any(|(table, column)| has_a_null(example, &table, &column));
    }
    let params = law_params.positional.iter().chain(law_params.options);
    let mut read = params.flat_map(|param| read_columns(param, example));
    read.any(|(table, column)| has_a_null(example, &table, &column))
}

fn input_columns(example: &Example) -> Vec<TableColumn> {
    example.dataset()[&example.subject]
        .columns
        .iter()
        .map(|column| (example.subject.clone(), column.clone()))
        .collect()
}

fn read_columns(param: &Param, example: &Example) -> Vec<TableColumn> {
    let call = &example.call;
    match param {
        Param::Reference(_) | Param::Keyword { .. } => input_columns(example),
        Param::Column(field) | Param::Columns(field) | Param::Output(field) => {
            subject_columns(call.get(field))
                .into_iter()
                .map(|column| (example.subject.clone(), column))
                .collect()
        }
        Param::TableColumn { table, schema, column } => {
            table_column(call, table, schema, column).into_iter().collect()
        }
        Param::Inputs { first, rest } => {
            let mut columns = read_columns(first, example);
            if let Some(Value::Inputs(more)) = call.get(rest) {
                columns.extend(more.iter().filter_map(input_column));
            }
            columns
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
        Some(Value::Columns(columns) | Value::Output(OutputContract::Names(columns))) => {
            columns.clone()
        }
        Some(Value::Output(OutputContract::Typed(columns))) => {
            columns.iter().map(|(name, _)| name.clone()).collect()
        }
        None
        | Some(
            Value::Output(OutputContract::Width(_))
            | Value::Keyword(_)
            | Value::Reference(_)
            | Value::Table(_)
            | Value::Schema(_)
            | Value::Flag(_)
            | Value::Pairs(_)
            | Value::Inputs(_),
        ) => Vec::new(),
    }
}

fn table_column(call: &Call, table: &str, schema: &str, column: &str) -> Option<TableColumn> {
    let (Some(Value::Table(table)), Some(Value::Column(column))) =
        (call.get(table), call.get(column))
    else {
        return None;
    };
    let schema = if let Some(Value::Schema(schema)) = call.get(schema) {
        schema.clone()
    } else {
        SchemaName::public()
    };
    Some((TableName::new(schema, table.clone()), column.clone()))
}

fn input_column(input: &Input) -> Option<TableColumn> {
    let schema = input.table.schema.clone().unwrap_or_else(SchemaName::public);
    Some((TableName::new(schema, input.table.name.clone()), input.column.clone()?))
}

fn has_a_null(example: &Example, table: &TableName, column: &ColumnName) -> bool {
    let dataset = example.dataset();
    let cells = dataset.get(table).map(|instance| column_cells(instance, column.as_str()));
    cells.is_some_and(|cells| cells.contains(&CellValue::Null))
}

pub(super) fn query_example(
    t_rows: &str,
    condition: ScalarExpression,
    out_rows: &str,
    holds: bool,
) -> Example {
    let cells = |columns, data| rows(columns, data).rows.into_iter().map(|row| row.cells).collect();
    let t_columns = [("a", SqlType::Int), ("b", SqlType::Int)];
    let t = ExampleTable::public("t", &t_columns, cells("a b", t_rows));
    let out = ExampleTable::public("out", &[("a", SqlType::Int)], cells("a", out_rows));
    let query = project(filter(scan("t", Some("t")), condition), vec![(ucol("a"), "a")]);
    Example {
        name: "query_example",
        subject: out.name.clone(),
        tables: vec![t, out],
        query: Some(query),
        call: not_null_law("a"),
        holds,
    }
}

#[test]
fn query_rows_must_match_duckdb_and_a_failing_query_example_gives_its_dataset() {
    let mut session = DuckDbSession::open().expect("DuckDB must open in memory");
    let t_rows = "1 0; 1 0; NULL 0; 2 NULL";
    let cases = [
        (t_rows, "1; 1", true),
        (t_rows, "1; 1; 1", false),
        (t_rows, "1", false),
        ("", "", true),
        ("", "1", false),
    ];
    for (t_rows, out_rows, matches) in cases {
        let example = query_example(t_rows, eq(ucol("a"), int_lit(1)), out_rows, true);
        let checked = subject_is_query_output(&mut session, &example);
        let mismatch = matches!(checked, Err(OracleError::OutputBagMismatch { .. }));
        let as_expected = if matches { checked.is_ok() } else { mismatch };
        assert!(as_expected, "{:?}: {checked:?}", example.dataset());
        if matches {
            check_example(&mut session, Forms::Both, &example);
        }
    }
    let example = query_example("1 1; NULL 1; 2 0", eq(ucol("b"), int_lit(1)), "1; NULL", false);
    assert_eq!(example.forms(Forms::Both), [Form::Law]);
    check_example(&mut session, Forms::Both, &example);
}
