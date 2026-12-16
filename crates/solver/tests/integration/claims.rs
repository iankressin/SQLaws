use std::collections::BTreeMap;

use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, Claim, ClaimLabel, ClaimResult, ColumnName,
    Counterexample, IrError, LawName, Literal, Message, Outcome, Piece, Probe,
    RelationalExpression, Row, ScalarExpression, SqlType, TableName, Timestamp, UnaryOp,
    VerificationSpec,
};
use sqlws_laws::{Call, Form, Relation, Site, Value, World, bind, holds};
use sqlws_solver::{SolverError, verify};

use crate::law_checks::pin::pin_dataset;
use crate::support::dsl::{
    agg_item, bin, bound, catalog, inputs, int_lit, not_null_col, null_col, numeric_cell,
    numeric_col, proj_item, row, scan, table_rows, table_schema, ucol, unary, uref,
};
use crate::support::host::CatalogHost;

fn orders_catalog() -> Catalog {
    catalog(vec![table_schema(
        "orders",
        vec![not_null_col("id", SqlType::Int), null_col("amount", SqlType::Int)],
    )])
}

fn orders() -> RelationalExpression {
    scan("orders", None)
}

fn claim(text: &str, probes: Vec<Probe>) -> Claim {
    let label =
        ClaimLabel { law: LawName::new("test"), text: text.to_owned(), part_of: None, on: None };
    Claim { label, probes }
}

fn probe(rows: RelationalExpression) -> Probe {
    Probe { rows, says: Message(Vec::new()) }
}

fn filter(input: RelationalExpression, predicate: ScalarExpression) -> RelationalExpression {
    RelationalExpression::Filter { input: Box::new(input), predicate }
}

fn text_lit(value: &str) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Text(value.to_owned()))
}

fn outcome(
    plan: &RelationalExpression,
    catalog: &Catalog,
    axioms: &[Claim],
    law: &Claim,
    max: usize,
) -> Outcome {
    let spec = VerificationSpec {
        catalog: catalog.clone(),
        axioms: axioms.to_vec(),
        laws: vec![law.clone()],
        max_bound: bound(max),
    };
    let results = verify(plan, &spec)
        .unwrap_or_else(|err| panic!("verify must succeed for `{}`: {err:?}", law.label.text));
    let [result]: [ClaimResult; 1] = results.try_into().unwrap_or_else(|results: Vec<_>| {
        panic!("expected one result for `{}`, got {}: {results:#?}", law.label.text, results.len())
    });
    assert_eq!(result.label, law.label, "the result must carry the law claim's label");
    result.outcome
}

fn null_amount(input: RelationalExpression) -> RelationalExpression {
    filter(input, unary(UnaryOp::IsNull, ucol("amount")))
}

fn counted(input: RelationalExpression) -> RelationalExpression {
    let grouped = RelationalExpression::Aggregate {
        input: Box::new(input),
        group_by: vec![uref("id")],
        aggregates: vec![agg_item(AggOp::count_star(), "n")],
    };
    filter(grouped, bin(BinaryOp::Gt, ucol("n"), int_lit(1)))
}

fn input_rows<'a>(counterexample: &'a Counterexample, table: &str) -> &'a [Row] {
    let instance = counterexample
        .inputs
        .get(&TableName::public(table))
        .unwrap_or_else(|| panic!("counterexample has no `{table}` table: {counterexample:#?}"));
    &instance.rows
}

#[test]
fn null_probe_row_violates_and_fills_the_witness() {
    let law = claim("amount is never NULL", vec![probe(null_amount(orders()))]);
    let violation = outcome(&orders(), &orders_catalog(), &[], &law, 3);
    let Outcome::Violated { counterexample, witness } = violation else {
        panic!("expected Violated, got {violation:#?}")
    };
    assert_eq!(witness.probe, 0);
    assert_eq!(witness.row.cells.len(), 2, "the witness row follows the probe's columns");
    assert_eq!(witness.row.cells[1], CellValue::Null);
    assert!(
        input_rows(&counterexample, "orders").contains(&witness.row),
        "witness {witness:?} must be an `orders` row of {counterexample:#?}"
    );
}

#[test]
fn axiom_claim_removes_the_violation() {
    let law = claim("amount is never NULL", vec![probe(null_amount(orders()))]);
    let axiom = claim("orders.amount is never NULL", vec![probe(null_amount(orders()))]);
    assert_eq!(
        outcome(&orders(), &orders_catalog(), &[axiom], &law, 3),
        Outcome::Proven { bound: bound(3), uses: Vec::new() }
    );
}

#[test]
fn empty_input_gives_a_witness_from_an_ungrouped_count() {
    let counted_all = RelationalExpression::Aggregate {
        input: Box::new(orders()),
        group_by: Vec::new(),
        aggregates: vec![agg_item(AggOp::count_star(), "n")],
    };
    let law = claim(
        "the result is never empty",
        vec![probe(filter(counted_all, bin(BinaryOp::Eq, ucol("n"), int_lit(0))))],
    );
    let catalog = orders_catalog();
    let violation = outcome(&orders(), &catalog, &[], &law, 3);
    let Outcome::Violated { counterexample, witness } = violation else {
        panic!("expected Violated, got {violation:#?}")
    };
    for table in catalog.tables.keys() {
        let instance = counterexample.inputs.get(table);
        assert!(
            instance.is_some_and(|instance| instance.rows.is_empty()),
            "input table `{table}` must be present and empty: {counterexample:#?}"
        );
    }
    assert_eq!(witness.row.cells, vec![CellValue::Int(0)]);
}

#[test]
fn duplicate_rows_are_found_by_a_grouped_count() {
    let catalog = orders_catalog();
    let law = claim("id is unique", vec![probe(counted(orders()))]);
    let violation = outcome(&orders(), &catalog, &[], &law, 3);
    let Outcome::Violated { counterexample, witness } = violation else {
        panic!("expected Violated, got {violation:#?}")
    };
    assert_eq!(witness.row.cells[1], CellValue::Int(2));
    let id = &witness.row.cells[0];
    let holders = input_rows(&counterexample, "orders")
        .iter()
        .filter(|row| row.cells.first() == Some(id))
        .count();
    assert_eq!(holders, 2, "two `orders` rows must hold id {id:?}: {counterexample:#?}");

    let axiom = claim("orders.id is unique", vec![probe(counted(orders()))]);
    assert_eq!(
        outcome(&orders(), &catalog, &[axiom], &law, 3),
        Outcome::Proven { bound: bound(3), uses: Vec::new() }
    );
}

#[test]
fn witness_comes_from_the_lowest_numbered_probe_with_a_row() {
    let id_is_null = filter(orders(), unary(UnaryOp::IsNull, ucol("id")));
    let law = claim(
        "id and amount are never NULL",
        vec![probe(id_is_null), probe(null_amount(orders()))],
    );
    let violation = outcome(&orders(), &orders_catalog(), &[], &law, 2);
    let Outcome::Violated { witness, .. } = violation else {
        panic!("expected Violated, got {violation:#?}")
    };
    assert_eq!(witness.probe, 1, "probe 0 can return no row because `id` is NOT NULL");
}

#[test]
fn text_literal_that_only_a_probe_holds_is_in_the_domain() {
    let catalog = catalog(vec![table_schema("users", vec![null_col("name", SqlType::Text)])]);
    let users = || scan("users", None);
    let blocked = |input| filter(input, bin(BinaryOp::Eq, ucol("name"), text_lit("blocked")));
    let law = claim("no user is blocked", vec![probe(blocked(users()))]);
    let violation = outcome(&users(), &catalog, &[], &law, 2);
    let Outcome::Violated { witness, .. } = violation else {
        panic!("expected Violated, got {violation:#?}")
    };
    assert_eq!(witness.row.cells, vec![CellValue::Text(String::from("blocked"))]);

    let axiom = claim("users holds no blocked name", vec![probe(blocked(users()))]);
    assert_eq!(
        outcome(&users(), &catalog, &[axiom], &law, 2),
        Outcome::Proven { bound: bound(2), uses: Vec::new() }
    );
}

fn total_of_t() -> RelationalExpression {
    let summed = RelationalExpression::Aggregate {
        input: Box::new(scan("t", None)),
        group_by: Vec::new(),
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("x")), "total")],
    };
    RelationalExpression::Project {
        input: Box::new(summed),
        items: vec![proj_item(ucol("total"), "total")],
    }
}

fn total_is_one(sum_of_totals: ScalarExpression) -> RelationalExpression {
    filter(total_of_t(), bin(BinaryOp::Eq, sum_of_totals, int_lit(1)))
}

#[test]
fn numeric_witness_is_read_after_decimal_refinement() {
    let catalog = catalog(vec![table_schema("t", vec![numeric_col("x", false)])]);
    let plan = scan("t", None);

    let total = || ucol("total");
    let thrice = bin(BinaryOp::Add, bin(BinaryOp::Add, total(), total()), total());
    let thirds = claim("three totals never make 1", vec![probe(total_is_one(thrice))]);
    assert_eq!(
        outcome(&plan, &catalog, &[], &thirds, 2),
        Outcome::Proven { bound: bound(2), uses: Vec::new() },
        "no decimal is a third"
    );

    let twice = bin(BinaryOp::Add, total(), total());
    let halves = claim("two totals never make 1", vec![probe(total_is_one(twice))]);
    let violation = outcome(&plan, &catalog, &[], &halves, 2);
    let Outcome::Violated { witness, .. } = violation else {
        panic!("expected Violated, got {violation:#?}")
    };
    assert_eq!(witness.row.cells, vec![numeric_cell("0.5")]);
}

#[test]
fn invalid_claims_are_rejected_before_solving() {
    let catalog = orders_catalog();
    let check = |axioms: &[Claim], law: Claim| {
        let spec = VerificationSpec {
            catalog: catalog.clone(),
            axioms: axioms.to_vec(),
            laws: vec![law],
            max_bound: bound(2),
        };
        verify(&orders(), &spec)
    };
    let ghost_table =
        || Err(SolverError::Ir(IrError::UnknownTable(TableName::public("ghost").qualifier())));
    let over_ghost = || claim("ghost is empty", vec![probe(scan("ghost", None))]);
    let valid = claim("amount is never NULL", vec![probe(null_amount(orders()))]);
    let names_ghost =
        Probe { rows: orders(), says: Message(vec![Piece::Value(ColumnName::new("ghost"))]) };

    assert_eq!(check(&[], over_ghost()), ghost_table(), "law probe over an unknown table");
    assert_eq!(check(&[over_ghost()], valid), ghost_table(), "axiom probe over an unknown table");
    assert_eq!(
        check(&[], claim("names ghost", vec![names_ghost])),
        Err(SolverError::Ir(IrError::UnknownColumn(uref("ghost")))),
        "piece naming a column the probe does not return"
    );
    assert_eq!(
        check(&[], claim("empty", Vec::new())),
        Err(SolverError::Ir(IrError::ClaimWithoutProbes { claim: String::from("empty") })),
        "law claim without probes"
    );
}

fn no_overlap_verdicts(ty: SqlType, rows: Vec<Row>) -> (bool, Outcome) {
    let catalog =
        catalog(vec![table_schema("spans", vec![null_col("lo", ty), null_col("hi", ty)])]);
    let spans = TableName::public("spans");
    let dataset = BTreeMap::from([(spans.clone(), table_rows(&["lo", "hi"], rows))]);
    let host = CatalogHost { catalog: &catalog };
    let subject = Relation::from_table(&catalog, &spans).expect("spans is in the catalog");
    let site = Site { subject: &subject, host: &host, form: Form::Law };
    let call = Call::new(LawName::new("no_overlap"))
        .with("start", Value::column("lo"))
        .with("end", Value::column("hi"));
    let world = World::new(&dataset[&spans], &dataset);
    let verdict = holds(&call, &site, &world).expect("holds reads the spans");
    let claims = bind(&call, &site).expect("no_overlap(lo, hi) binds");
    let [law]: [Claim; 1] = claims.try_into().expect("one call gives one claim");
    let axioms = pin_dataset(&catalog, &dataset);
    let result = outcome(&scan("spans", None), &catalog, &axioms, &law, 2);
    (verdict, result)
}

fn assert_no_overlap_agrees(ty: SqlType, rows: Vec<Row>, expected: bool) {
    let shown = format!("{rows:?}");
    let (verdict, result) = no_overlap_verdicts(ty, rows);
    assert_eq!(verdict, expected, "holds on {shown}");
    if expected {
        assert!(
            matches!(result, Outcome::Proven { bound: proven, .. } if proven == bound(2)),
            "{shown}: {result:#?}"
        );
    } else {
        assert!(matches!(result, Outcome::Violated { .. }), "{shown}: {result:#?}");
    }
}

#[test]
fn no_overlap_follows_postgres_numeric_nan_and_infinity_order() {
    let number = numeric_cell;
    let cases = [
        (vec![row([number("0"), number("NaN")]), row([number("5"), number("10")])], false),
        (vec![row([number("NaN"), number("NaN")]), row([number("0"), number("10")])], true),
        (
            vec![row([number("-Infinity"), number("0")]), row([number("0"), number("Infinity")])],
            true,
        ),
    ];
    for (rows, expected) in cases {
        assert_no_overlap_agrees(SqlType::Numeric, rows, expected);
    }
    let at = |micros| CellValue::TimestampTz(Timestamp::from_micros(micros).expect("a timestamp"));
    let (past, future) = (
        CellValue::TimestampTz(Timestamp::NEG_INFINITY),
        CellValue::TimestampTz(Timestamp::INFINITY),
    );
    let cases = [
        (vec![row([past.clone(), at(0)]), row([at(0), future.clone()])], true),
        (vec![row([past, future]), row([at(0), at(1)])], false),
    ];
    for (rows, expected) in cases {
        assert_no_overlap_agrees(SqlType::TimestampTz, rows, expected);
    }
}

fn tokens_and_totals() -> Catalog {
    catalog(vec![
        table_schema("tokens", vec![not_null_col("id", SqlType::Int)]),
        table_schema("totals", vec![numeric_col("amount", true)]),
    ])
}

fn amount_bound_claim(catalog: &Catalog, law: &str) -> Claim {
    let subject = Relation::from_table(catalog, &TableName::public("totals"))
        .expect("totals is in the catalog");
    let host = CatalogHost { catalog };
    let site = Site { subject: &subject, host: &host, form: Form::Law };
    let call = Call::new(LawName::new(law))
        .with("input_table", Value::table("tokens"))
        .with("output_column", Value::column("amount"));
    let claims = bind(&call, &site).unwrap_or_else(|err| panic!("{law} must bind: {err:?}"));
    let [claim] = <[Claim; 1]>::try_from(claims).expect("one claim");
    claim
}

fn one_token_and_amount(law: &str, amount: &str) -> Outcome {
    let catalog = tokens_and_totals();
    let dataset = inputs([
        ("tokens", table_rows(&["id"], vec![row([CellValue::Int(1)])])),
        ("totals", table_rows(&["amount"], vec![row([numeric_cell(amount)])])),
    ]);
    let axioms = pin_dataset(&catalog, &dataset);
    let claim = amount_bound_claim(&catalog, law);
    outcome(&scan("totals", None), &catalog, &axioms, &claim, 1)
}

#[test]
fn at_most_once_and_at_least_once_follow_postgres_numeric_special_values() {
    let cases = [
        ("at_most_once", "-Infinity", true),
        ("at_least_once", "-Infinity", false),
        ("at_least_once", "Infinity", true),
        ("at_most_once", "Infinity", false),
        ("at_most_once", "NaN", false),
    ];
    for (law, amount, holds) in cases {
        let outcome = one_token_and_amount(law, amount);
        assert_eq!(
            matches!(outcome, Outcome::Proven { .. }),
            holds,
            "{law} over one token and SUM(amount) = {amount}: {outcome:#?}"
        );
    }
}
