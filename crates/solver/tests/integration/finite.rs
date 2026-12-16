use crate::support::prelude::*;

fn x_rows(values: &[Option<&str>]) -> Dataset {
    let rows = values.iter().map(|value| row([value.map_or(CellValue::Null, numeric_cell)]));
    inputs([("t", table_rows(&["x"], rows.collect()))])
}

fn witness_of(plan: &RelationalExpression, checked: &Verifier, law: &Call) -> Option<Witness> {
    checked.violation(plan, law).map(|(_, witness)| witness)
}

fn sum_of_x(group_by: &[&str]) -> RelationalExpression {
    let group_by = group_by.iter().copied().map(uref).collect();
    aggregate(scan("t", None), group_by, vec![agg_sum(uref("x"), "total")])
}

fn x_minus_x(input: RelationalExpression) -> RelationalExpression {
    project(input, vec![(sub(ucol("x"), ucol("x")), "total")])
}

fn bags_of_up_to_two_rows() -> Vec<Vec<Option<&'static str>>> {
    let x_values =
        [None, Some("-Infinity"), Some("-1.5"), Some("0"), Some("Infinity"), Some("NaN")];
    let singles = x_values.iter().map(|value| vec![*value]);
    let pairs = x_values.iter().enumerate().flat_map(|(index, first)| {
        x_values.iter().skip(index).map(move |second| vec![*first, *second])
    });
    std::iter::once(Vec::new()).chain(singles).chain(pairs).collect()
}

#[test]
fn holds_agrees_with_the_solver_on_every_table_of_up_to_two_rows() {
    let catalog = tables(&[("t", "x numeric")]);
    let bags = bags_of_up_to_two_rows();
    assert_eq!(bags.len(), 28);
    let mut holding = 0;
    for values in &bags {
        holding += usize::from(holds_on_scan(&catalog, "t", &finite_law("x"), &x_rows(values)));
    }
    assert_eq!(holding, 6);
}

#[test]
fn a_sum_is_finite_unless_it_is_null_or_a_special_value_reaches_it() {
    let catalog = tables(&[("t", "x numeric")]);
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
        let outcome =
            pinned_outcome(&catalog, &sum_of_x(&[]), &finite_law("total"), &x_rows(values), 2);
        let witness = violation_up_to(outcome, 2).map(|(_, witness)| witness);
        let expected = total.map(|total| Witness { probe: 0, row: Row { cells: vec![total] } });
        assert_eq!(witness, expected, "SUM over {values:?}");
    }
}

#[test]
fn a_finite_axiom_proves_the_output_and_nan_breaks_finite_past_filters_typmods_and_subtraction() {
    let nan = Some(Witness { probe: 0, row: row([numeric_cell("NaN")]) });
    let without_nan = scan_where("t", neq(ucol("x"), numeric_lit("NaN")));
    let law = finite_law("total");
    let keyed_x = verifier(tables(&[("t", "k int, x numeric")]), 3);
    let x_never_null = keyed_x.with(vec![not_null_axiom("t", "x")]);
    for plan in [sum_of_x(&["k"]), x_minus_x(scan("t", None))] {
        keyed_x.with(vec![finite_axiom("t", "x")]).proves(&plan, &law);
        let witness = witness_of(&plan, &x_never_null, &law);
        let total = witness.as_ref().and_then(|witness| witness.row.cells.last());
        assert!(
            total.is_some_and(|total| *total != CellValue::Null),
            "a non-NULL `x` must still break `finite(total)` over {plan:#?}: {witness:?}"
        );
    }
    let infinite_x = x_minus_x(without_nan.clone());
    assert_eq!(witness_of(&infinite_x, &x_never_null, &law), nan, "Infinity - Infinity");

    let law = finite_law("x");
    let never_null = verifier(tables(&[("t", "x numeric not null")]), 2);
    let positive = gt(ucol("x"), numeric_lit("0"));
    let below_infinity = neq(ucol("x"), numeric_lit("Infinity"));
    let plan = scan_where("t", and(positive, below_infinity));
    assert_eq!(witness_of(&plan, &never_null, &law), nan, "NaN sorts above every number");
    let typmod = verifier(tables(&[("t", "x numeric(10,2) not null")]), 2);
    assert_eq!(witness_of(&scan("t", None), &typmod, &law), nan);
    typmod.proves(&without_nan, &law);
}
