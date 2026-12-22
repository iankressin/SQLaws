use crate::support::pin::{largest_table, pin_dataset};
use crate::support::prelude::*;

fn safe_division() -> Call {
    Call::new(LawName::new("safe_division"))
}

fn division(guard: Option<&str>) -> ZeroDivisorSite {
    ZeroDivisorSite {
        expression: guard.map_or_else(|| "n / d".to_owned(), |g| format!("n / NULLIF(d, {g})")),
        numerator: ColumnName::new("n"),
        denominator: ColumnName::new("d"),
        null_if: guard.map(ColumnName::new),
        reached: None,
    }
}

#[test]
fn projected_divisions_match_a_direct_check_on_sampled_rows() {
    let catalog = tables(&[("t", "n int, d int, g int")]);
    let plan = project_columns(scan("t", None), &["n", "d", "g"]);
    let subject = Relation::from_plan(&catalog, plan).unwrap();
    let host = QueryHost {
        tables: CatalogHost { catalog: &catalog },
        zero_divisors: &[division(Some("g"))],
    };
    let site = Site { subject: &subject, host: &host, form: Form::Law };
    let verdict = |dataset: Dataset| {
        let output = &dataset[&TableName::public("t")];
        let fails = output.rows.iter().any(|row| {
            matches!(row.cells.as_slice(), [n, CellValue::Int(0), g]
                if !n.is_null() && g != &CellValue::Int(0))
        });
        let result = holds(&safe_division(), &site, &World::new(output, &dataset)).unwrap();
        assert_eq!(result, !fails, "{dataset:?}");
        result
    };
    let sample = spec(catalog.clone(), Vec::new(), Vec::new(), 3);
    let rows = sample_valid_datasets(&sample, 3, 0, 500, |_| true);
    let results = rows.into_iter().map(verdict).collect::<BTreeSet<_>>();
    assert_eq!(results, BTreeSet::from([false, true]));
}

fn check(
    data: &Db,
    plan: &RelationalExpression,
    zero_divisors: &[ZeroDivisorSite],
    output: &TableInstance,
    failure: Option<Witness>,
) {
    let host = QueryHost { tables: CatalogHost { catalog: &data.catalog }, zero_divisors };
    let subject = Relation::from_plan(&data.catalog, plan.clone()).unwrap();
    let site = Site { subject: &subject, host: &host, form: Form::Law };
    let verdict = holds(&safe_division(), &site, &World::new(output, &data.tables));
    let expected = (Ok(failure.is_none()), failure);
    let claims = bind(&safe_division(), &site).unwrap();
    let [claim] = claims.as_slice() else { panic!("expected one claim: {claims:?}") };
    let bound = largest_table(&data.tables);
    let pins = pin_dataset(&data.catalog, &data.tables);
    let outcome = claim_outcome(plan, &data.catalog, &pins, claim, bound);
    let actual = violation_up_to(outcome, bound).map(|(cx, witness)| {
        assert_bag_eq(&data.tables[&TableName::public("t")], input_table(&cx, "t")).unwrap();
        assert_bag_eq(output, &cx.output).unwrap();
        witness
    });
    assert_eq!((verdict, actual), expected, "{zero_divisors:?} on {output:?}");
}

#[test]
fn projected_operands_obey_null_nan_infinity_and_nullif_semantics() {
    for (ddl, input, offending) in [
        ("n int, d int", "", None),
        ("n int, d int", "NULL 0; 1 NULL; 0 -1", None),
        ("n int, d int", "0 0", Some(0_usize)),
        ("n int, d int", "2 1; 7 0; 7 0", Some(1)),
        ("n int, d numeric", "1 0.5; 3 0.0", Some(1)),
        ("n numeric, d numeric", "NaN 0.0; 2.0 NaN", None),
        ("n numeric, d numeric", "Infinity 0.0", Some(0)),
        ("n numeric, d numeric", "-Infinity 0.0", Some(0)),
        ("n int, d int, g int", "7 0 0; 7 1 1", None),
        ("n int, d int, g int", "7 0 1", Some(0)),
        ("n int, d int, g int", "7 0 NULL", Some(0)),
    ] {
        let data = db(&[("t", ddl, input)]);
        let output = &data.tables[&TableName::public("t")];
        let names: Vec<_> = output.columns.iter().map(ColumnName::as_str).collect();
        let plan = project_columns(scan("t", None), &names);
        let site = division(names.get(2).copied());
        let failure = offending.map(|index| Witness { probe: 0, row: output.rows[index].clone() });
        check(&data, &plan, &[site], output, failure);
    }
}

#[test]
fn a_guarded_division_does_not_protect_another_site() {
    let data = db(&[("t", "n int, d int, g int", "7 0 0")]);
    let output = &data.tables[&TableName::public("t")];
    let plan = project_columns(scan("t", None), &["n", "d", "g"]);
    let failure = Witness { probe: 1, row: row([CellValue::Int(7), CellValue::Int(0)]) };
    check(&data, &plan, &[division(Some("g")), division(None)], output, Some(failure));
}

#[test]
fn a_case_division_fails_only_on_the_rows_that_reach_it() {
    for (least, input, output, offending) in [
        (1, "7 0; 7 0; 7 1; 7 NULL", "7 0 NULL; 7 0 NULL; 7 1 true; 7 NULL NULL", None),
        (0, "7 -1; 7 0; 7 0", "7 -1 NULL; 7 0 true; 7 0 true", Some("7 0")),
        (0, "NULL 0; 7 NULL", "NULL 0 true; 7 NULL NULL", None),
        (0, "", "", None),
    ] {
        let data = db(&[("t", "n int, d int", input)]);
        let guard = gte(ucol("d"), int_lit(least));
        let reached = case_when([(guard, bool_lit(true))], null_lit());
        let items = vec![(ucol("n"), "n"), (ucol("d"), "d"), (reached, "r")];
        let plan = project(scan("t", None), items);
        let witness = |cells| Witness { probe: 0, row: rows("n d", cells).rows[0].clone() };
        let site = ZeroDivisorSite { reached: Some(ColumnName::new("r")), ..division(None) };
        check(&data, &plan, &[site], &rows("n d r", output), offending.map(witness));
    }
}

#[test]
fn constant_operands_can_fail_even_when_the_projection_is_empty() {
    let data = db(&[("t", "x int", "")]);
    for guard in [0, 1] {
        let items = vec![(int_lit(7), "n"), (int_lit(0), "d"), (int_lit(guard), "g")];
        let plan = project(scan("t", None), items);
        let failure = (guard != 0).then(|| Witness {
            probe: 0,
            row: row([CellValue::Int(7), CellValue::Int(0), CellValue::Int(i128::from(guard))]),
        });
        check(&data, &plan, &[division(Some("g"))], &rows("n d g", ""), failure);
    }
}

#[test]
fn only_the_global_count_produces_a_zero_denominator_on_empty_input() {
    let data = db(&[("t", "x int", "")]);
    for (group, output) in [(vec![], "1 0"), (vec![uref("x")], "")] {
        let counted = aggregate(scan("t", None), group, vec![agg_count_star("c")]);
        let plan = project(counted, vec![(int_lit(1), "n"), (ucol("c"), "d")]);
        let output = rows("n d", output);
        let failure = output.rows.first().map(|row| Witness { probe: 0, row: row.clone() });
        check(&data, &plan, &[division(None)], &output, failure);
    }
}
