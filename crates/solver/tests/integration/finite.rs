use std::collections::BTreeMap;

use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, ClaimResult, Counterexample, Outcome,
    RelationalExpression, Row, SqlType, TableInstance, TableName, Witness,
};
use sqlws_laws::Call;
use sqlws_solver::verify;

use crate::law_checks::pin::pin_dataset;
use crate::oracle::assert_bag_eq;
use crate::support::assert::assert_proven;
use crate::support::case::{CallSpec, verified};
use crate::support::dsl::{
    agg_item, bin, bound, catalog, finite_axiom, finite_law, inputs, not_null_axiom, null_col,
    numeric_cell, numeric_col, numeric_lit, numeric_typmod_col, proj_item, row, scan, spec,
    table_rows, table_schema, ucol, uref,
};

type Dataset = BTreeMap<TableName, TableInstance>;

const X_VALUES: [Option<&str>; 6] =
    [None, Some("-Infinity"), Some("-1.5"), Some("0"), Some("Infinity"), Some("NaN")];

fn x_catalog() -> Catalog {
    catalog(vec![table_schema("t", vec![numeric_col("x", true)])])
}

fn kx_catalog() -> Catalog {
    catalog(vec![table_schema("t", vec![null_col("k", SqlType::Int), numeric_col("x", true)])])
}

fn x_rows(values: &[Option<&str>]) -> Dataset {
    let rows = values.iter().map(|value| row([value.map_or(CellValue::Null, numeric_cell)]));
    inputs([("t", table_rows(&["x"], rows.collect()))])
}

fn table_t(dataset: &Dataset) -> &TableInstance {
    dataset.get(&TableName::public("t")).expect("the dataset must hold `t`")
}

fn bags_of_up_to_two_rows() -> Vec<Vec<Option<&'static str>>> {
    let singles = X_VALUES.iter().map(|value| vec![*value]);
    let pairs = X_VALUES.iter().enumerate().flat_map(|(index, first)| {
        X_VALUES.iter().skip(index).map(move |second| vec![*first, *second])
    });
    std::iter::once(Vec::new()).chain(singles).chain(pairs).collect()
}

fn verdict_on(
    plan: &RelationalExpression,
    law: &Call,
    dataset: &Dataset,
) -> Option<(Counterexample, Witness)> {
    let checked = spec(x_catalog(), Vec::new(), vec![law.clone()], 2);
    let mut pinned = checked.bind(plan).expect("the law must bind").spec;
    pinned.axioms.extend(pin_dataset(&pinned.catalog, dataset));
    let results = verify(plan, &pinned).expect("verification must succeed");
    let [result] = <[ClaimResult; 1]>::try_from(results).expect("one law, one result");
    match result.outcome {
        Outcome::Violated { counterexample, witness } => Some((counterexample, witness)),
        Outcome::Proven { bound: proven, uses: _ } => {
            assert_eq!(proven, bound(2));
            None
        }
    }
}

fn witness_of(plan: &RelationalExpression, checked: &CallSpec) -> Option<Witness> {
    let pairs = verified(plan, checked);
    let [(_, result)] = <[(Call, ClaimResult); 1]>::try_from(pairs).expect("one law, one result");
    match result.outcome {
        Outcome::Violated { counterexample: _, witness } => Some(witness),
        Outcome::Proven { bound: _, uses: _ } => None,
    }
}

fn sum_of_x(group_by: &[&str]) -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(scan("t", None)),
        group_by: group_by.iter().copied().map(uref).collect(),
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("x")), "total")],
    }
}

fn x_minus_x(input: RelationalExpression) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(input),
        items: vec![proj_item(bin(BinaryOp::Sub, ucol("x"), ucol("x")), "total")],
    }
}

fn t_without_nan() -> RelationalExpression {
    RelationalExpression::Filter {
        input: Box::new(scan("t", None)),
        predicate: bin(BinaryOp::Neq, ucol("x"), numeric_lit("NaN")),
    }
}

fn x_never_null(law: &Call) -> CallSpec {
    spec(kx_catalog(), vec![not_null_axiom("t", "x")], vec![law.clone()], 3)
}

#[test]
fn holds_agrees_with_the_solver_on_every_table_of_up_to_two_rows() {
    let plan = scan("t", None);
    let law = finite_law("x");
    let judge = spec(x_catalog(), Vec::new(), vec![law.clone()], 2);
    let bags = bags_of_up_to_two_rows();
    assert_eq!(bags.len(), 28);
    let mut holding = 0;
    for values in &bags {
        let dataset = x_rows(values);
        let rows = table_t(&dataset);
        let holds = judge.law_holds(&plan, &law, &dataset, rows).expect("holds must judge `t`");
        let verdict = verdict_on(&plan, &law, &dataset);
        assert_eq!(verdict.is_none(), holds, "{values:?}: holds is {holds}, solver {verdict:#?}");
        if let Some((counterexample, _)) = verdict {
            let found = counterexample.inputs.get(&TableName::public("t"));
            let found = found.unwrap_or_else(|| panic!("{values:?}: the counterexample lacks `t`"));
            assert_bag_eq(rows, found).unwrap_or_else(|err| panic!("{values:?}: {err:?}"));
        }
        holding += usize::from(holds);
    }
    assert_eq!(holding, 6);
}

#[test]
fn a_sum_is_finite_unless_it_is_null_or_a_special_value_reaches_it() {
    let special = |text| Some(numeric_cell(text));
    let cases: [(&[Option<&str>], Option<CellValue>); 8] = [
        (&[], Some(CellValue::Null)),
        (&[None, None], Some(CellValue::Null)),
        (&[Some("1.5"), None], None),
        (&[Some("1.5"), Some("-1.5")], None),
        (&[Some("Infinity"), Some("-Infinity")], special("NaN")),
        (&[Some("Infinity"), Some("Infinity")], special("Infinity")),
        (&[Some("-Infinity"), Some("1")], special("-Infinity")),
        (&[Some("NaN"), None], special("NaN")),
    ];
    for (values, total) in cases {
        let violation = verdict_on(&sum_of_x(&[]), &finite_law("total"), &x_rows(values));
        let witness = violation.map(|(_, witness)| witness);
        let expected = total.map(|total| Witness { probe: 0, row: Row { cells: vec![total] } });
        assert_eq!(witness, expected, "SUM over {values:?}");
    }
}

#[test]
fn a_finite_axiom_on_the_input_proves_the_output() {
    let law = finite_law("total");
    for plan in [sum_of_x(&["k"]), x_minus_x(scan("t", None))] {
        let with_axiom = spec(kx_catalog(), vec![finite_axiom("t", "x")], vec![law.clone()], 3);
        assert_proven(&plan, &with_axiom, &law, 3);
        let witness = witness_of(&plan, &x_never_null(&law));
        let total = witness.as_ref().and_then(|witness| witness.row.cells.last());
        assert!(
            total.is_some_and(|total| *total != CellValue::Null),
            "a non-NULL `x` must still break `finite(total)` over {plan:#?}: {witness:?}"
        );
    }
    let nan = Witness { probe: 0, row: row([numeric_cell("NaN")]) };
    let infinite_x = x_minus_x(t_without_nan());
    assert_eq!(witness_of(&infinite_x, &x_never_null(&law)), Some(nan), "Infinity - Infinity");
}

#[test]
fn a_positive_filter_keeps_nan() {
    let law = finite_law("x");
    let never_null = catalog(vec![table_schema("t", vec![numeric_col("x", false)])]);
    let checked = spec(never_null, Vec::new(), vec![law], 2);
    let positive = bin(BinaryOp::Gt, ucol("x"), numeric_lit("0"));
    let below_infinity = bin(BinaryOp::Neq, ucol("x"), numeric_lit("Infinity"));
    let plan = RelationalExpression::Filter {
        input: Box::new(scan("t", None)),
        predicate: bin(BinaryOp::And, positive, below_infinity),
    };
    let nan = Witness { probe: 0, row: row([numeric_cell("NaN")]) };
    assert_eq!(witness_of(&plan, &checked), Some(nan), "NaN sorts above every number");
}

#[test]
fn a_typmod_column_breaks_finite_only_with_nan() {
    let law = finite_law("x");
    let typmod = catalog(vec![table_schema("t", vec![numeric_typmod_col("x", false, 10, 2)])]);
    let checked = spec(typmod, Vec::new(), vec![law.clone()], 2);
    let nan = Witness { probe: 0, row: row([numeric_cell("NaN")]) };
    assert_eq!(witness_of(&scan("t", None), &checked), Some(nan));
    assert_proven(&t_without_nan(), &checked, &law, 2);
}
