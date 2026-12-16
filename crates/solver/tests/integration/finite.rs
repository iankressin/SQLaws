use std::collections::BTreeMap;

use sqlws_ir::{
    BinaryOp, Catalog, CellValue, ClaimResult, Counterexample, Outcome, RelationalExpression, Row,
    TableInstance, TableName, Witness,
};
use sqlws_laws::Call;
use sqlws_solver::{InputDomain, verify};

use crate::law_checks::pin::pin_dataset;
use crate::oracle::assert_bag_eq;
use crate::support::assert::{Verifier, verifier};
use crate::support::dsl::{
    agg_sum, aggregate, and, bin, bound, finite_axiom, finite_law, gt, inputs, neq, not_null_axiom,
    numeric_cell, numeric_lit, numeric_typmod_col, project, row, scan, scan_where, spec,
    table_catalog, table_rows, tables, ucol, uref,
};

type Dataset = BTreeMap<TableName, TableInstance>;

const X_VALUES: [Option<&str>; 6] =
    [None, Some("-Infinity"), Some("-1.5"), Some("0"), Some("Infinity"), Some("NaN")];

fn x_catalog() -> Catalog {
    tables(&[("t", "x numeric")])
}

fn kx_catalog() -> Catalog {
    tables(&[("t", "k int, x numeric")])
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

fn witness_of(plan: &RelationalExpression, checked: &Verifier, law: &Call) -> Option<Witness> {
    match checked.outcome_in(plan, law, InputDomain::POSTGRES) {
        Outcome::Violated { counterexample: _, witness } => Some(witness),
        Outcome::Proven { bound: _, uses: _ } => None,
    }
}

fn nan_witness() -> Witness {
    Witness { probe: 0, row: row([numeric_cell("NaN")]) }
}

fn sum_of_x(group_by: &[&str]) -> RelationalExpression {
    let group_by = group_by.iter().copied().map(uref).collect();
    aggregate(scan("t", None), group_by, vec![agg_sum(uref("x"), "total")])
}

fn x_minus_x(input: RelationalExpression) -> RelationalExpression {
    project(input, vec![(bin(BinaryOp::Sub, ucol("x"), ucol("x")), "total")])
}

fn t_without_nan() -> RelationalExpression {
    scan_where("t", neq(ucol("x"), numeric_lit("NaN")))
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
    let x_never_null = verifier(kx_catalog(), 3).with(vec![not_null_axiom("t", "x")]);
    for plan in [sum_of_x(&["k"]), x_minus_x(scan("t", None))] {
        verifier(kx_catalog(), 3).with(vec![finite_axiom("t", "x")]).proves(&plan, &law);
        let witness = witness_of(&plan, &x_never_null, &law);
        let total = witness.as_ref().and_then(|witness| witness.row.cells.last());
        assert!(
            total.is_some_and(|total| *total != CellValue::Null),
            "a non-NULL `x` must still break `finite(total)` over {plan:#?}: {witness:?}"
        );
    }
    let infinite_x = x_minus_x(t_without_nan());
    assert_eq!(
        witness_of(&infinite_x, &x_never_null, &law),
        Some(nan_witness()),
        "Infinity - Infinity"
    );
}

#[test]
fn nan_breaks_finite_past_a_positive_filter_and_in_a_typmod_column() {
    let law = finite_law("x");
    let never_null = verifier(tables(&[("t", "x numeric not null")]), 2);
    let positive = gt(ucol("x"), numeric_lit("0"));
    let below_infinity = neq(ucol("x"), numeric_lit("Infinity"));
    let plan = scan_where("t", and(positive, below_infinity));
    assert_eq!(
        witness_of(&plan, &never_null, &law),
        Some(nan_witness()),
        "NaN sorts above every number"
    );

    let typmod = verifier(table_catalog("t", vec![numeric_typmod_col("x", false, 10, 2)]), 2);
    assert_eq!(witness_of(&scan("t", None), &typmod, &law), Some(nan_witness()));
    typmod.proves(&t_without_nan(), &law);
}
