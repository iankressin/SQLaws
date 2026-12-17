use crate::support::prelude::*;

fn compare() -> Call {
    Call::new(LawName::new("same_as")).with("reference", Value::Reference("prior.sql".to_owned()))
}

#[test]
fn comparison_checks_numeric_equality_including_nan_nulls_and_repeated_rows() {
    let query = scan("actual", None);
    for (actual, prior, expected) in [
        ("", "", true),
        ("1.00; 2.0; 1.00", "1.0; 1.0; 2.0", true),
        ("NaN; NULL; NULL", "NULL; NaN; NULL", true),
        ("NaN; NULL; NULL", "NULL; NaN; NaN", false),
        ("NULL; 2.0", "NULL; NULL", false),
        ("", "NULL", false),
    ] {
        let data = db(&[("actual", "id numeric", actual), ("prior", "item numeric", prior)]);
        let outcome = pinned_outcome(&data.catalog, &query, &compare(), &data.tables, 3);
        assert_eq!(
            matches!(outcome, Outcome::Proven { .. }),
            expected,
            "{actual} and {prior}: {outcome:?}"
        );
        assert_eq!(holds_on_scan(&data.catalog, "actual", &compare(), &data.tables), expected);
    }
}

#[test]
fn comparison_promotes_int_and_keeps_an_independent_reference_table_in_scope() {
    let data =
        db(&[("actual", "id int", "NULL; 2; 2"), ("prior", "item numeric", "2.0; NULL; 2.0")]);
    let query = scan("actual", None);
    let outcome = pinned_outcome(&data.catalog, &query, &compare(), &data.tables, 3);
    assert!(matches!(outcome, Outcome::Proven { .. }), "{outcome:?}");
    assert!(holds_on_scan(&data.catalog, "actual", &compare(), &data.tables));
    let (counterexample, _) = verifier(data.catalog, 2).violation(&query, &compare()).unwrap();
    assert_eq!(counterexample.inputs.len(), 2);
    let actual = input_table(&counterexample, "actual");
    let prior = input_table(&counterexample, "prior");
    assert_ne!(actual.rows.len(), prior.rows.len());
}

#[test]
fn check_determinism_at_the_full_bound_before_reporting_a_smaller_difference() {
    let catalog = tables(&[("actual", "id int, score int"), ("prior", "id int")]);
    let order = OrderKey {
        expr: ucol("score"),
        direction: SortDirection::Desc,
        nulls: NullPlacement::Last,
    };
    let limit = OrderedLimit { id: LimitId(0), count: 1, keys: vec![order] };
    let top = RelationalExpression::Limit { input: Box::new(scan("actual", None)), limit };
    let plan = project_columns(top, &["id"]);
    let check = verifier(catalog.clone(), 2);
    let (spec, _) = check.spec(&compare()).bind_one(&plan);
    assert!(matches!(verify(&plan, &spec), Err(SolverError::Inconclusive { .. })));
    assert!(matches!(check.smt2(&plan, &compare()), Err(SolverError::Inconclusive { .. })));
    assert!(verifier(catalog, 1).violation(&plan, &compare()).is_some());
}
