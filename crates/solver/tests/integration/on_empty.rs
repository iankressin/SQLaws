use crate::support::pin::largest_table;
use crate::support::prelude::*;

fn on_empty(expected: &'static str) -> Call {
    Call::new(LawName::new("on_empty")).with("expected", Value::Keyword(expected))
}

fn check(data: &Db, plan: &RelationalExpression, output: &TableInstance, valid: &[&str]) {
    data.assert_replays_to(plan, output);
    let bound = largest_table(&data.tables);
    let verifier = verifier(data.catalog.clone(), bound);
    for expected in ["zero", "null", "no_rows"] {
        let call = on_empty(expected);
        let holds = verifier.spec(&call).law_holds(plan, &call, &data.tables, output);
        let wanted = valid.contains(&expected);
        assert_eq!(holds, Ok(wanted), "{expected}: {plan:?}, {:?}", data.tables);
        let outcome = pinned_outcome(&data.catalog, plan, &call, &data.tables, bound);
        let violation = violation_up_to(outcome, bound);
        assert_eq!(violation.is_none(), wanted, "{expected}: {plan:?}, {violation:?}");
        if let Some((cx, _)) = violation {
            assert_bag_eq(output, &cx.output).unwrap();
        }
    }
}

fn count(input: RelationalExpression) -> RelationalExpression {
    aggregate(input, vec![], vec![agg_count_star("n")])
}

#[test]
fn empty_global_aggregates_return_one_row_but_grouping_and_limit_zero_do_not() {
    let data = db(&[("t", "x int, y numeric", "")]);
    let input = scan("t", None);
    let counted = count(input.clone());
    check(&data, &counted, &rows("n", "0"), &["zero"]);
    let total = aggregate(input.clone(), vec![], vec![agg_sum(uref("x"), "s")]);
    check(&data, &total, &rows("s", "NULL"), &["null"]);
    let max = agg_item(AggOp::of(AggFunc::Max, uref("y")), "m");
    let maximum = aggregate(input.clone(), vec![], vec![max]);
    check(&data, &maximum, &rows("m", "NULL"), &["null"]);
    let fallback = bin(BinaryOp::Coalesce, ucol("m"), numeric_lit("0.0"));
    check(&data, &project(maximum, vec![(fallback, "m")]), &rows("m", "0.0"), &["zero"]);
    let grouped = aggregate(input, vec![uref("x")], vec![agg_count_star("n")]);
    check(&data, &grouped, &rows("x n", ""), &["no_rows"]);
    let key =
        OrderKey { expr: ucol("n"), direction: SortDirection::Asc, nulls: NullPlacement::Last };
    let limit = OrderedLimit { id: LimitId(0), partition: Vec::new(), count: 0, keys: vec![key] };
    let limited = RelationalExpression::Limit { input: Box::new(counted), limit };
    check(&data, &limited, &rows("n", ""), &["no_rows"]);
}

#[test]
fn nested_count_text_zero_and_multiple_columns_fail_scalar_contracts() {
    let data = db(&[("t", "x int", "")]);
    let counted = count(scan("t", None));
    check(&data, &count(counted.clone()), &rows("n", "1"), &[]);
    let text = project(counted, vec![(text_lit("0"), "s")]);
    check(&data, &text, &rows("s", "'0'"), &[]);
    let wide =
        aggregate(scan("t", None), vec![], vec![agg_count_star("n"), agg_sum(uref("x"), "s")]);
    check(&data, &wide, &rows("n s", "0 NULL"), &[]);
}

#[test]
fn only_scanned_base_tables_matter_even_when_filters_or_joins_hide_every_row() {
    let hidden = count(scan_where("t", gt(ucol("x"), int_lit(10))));
    let data = db(&[("t", "x int", "NULL; NULL; 7")]);
    let zero = rows("n", "0");
    check(&data, &scan("t", None), &rows("x", "NULL; NULL; 7"), &["zero", "null", "no_rows"]);
    check(&data, &hidden, &zero, &["zero", "null", "no_rows"]);
    let on = eq(qcol("t", "x"), qcol("u", "x"));
    let joined = count(join(JoinKind::Inner, scan("t", None), scan("u", None), on));
    for (left, right) in [("", "NULL"), ("7", "")] {
        let data = db(&[("t", "x int", left), ("u", "x int", right)]);
        check(&data, &joined, &zero, &["zero", "null", "no_rows"]);
    }
    let data = db(&[("t", "x int", ""), ("u", "x int", "7")]);
    check(&data, &hidden, &zero, &["zero"]);
    check(&data.emptied(), &joined, &zero, &["zero"]);
}

#[test]
fn the_empty_input_restriction_does_not_hide_other_law_violations() {
    let laws = vec![on_empty("no_rows"), not_null_law("x")];
    let spec = spec(tables(&[("t", "x int")]), vec![], laws, 1);
    let results = verified_in_domain(&scan("t", None), &spec, InputDomain::POSTGRES);
    assert!(matches!(results[0].1.outcome, Outcome::Proven { .. }));
    let (cx, _) = violated(results[1].1.outcome.clone());
    assert_eq!(input_cells(&cx, "t", "x"), [CellValue::Null]);
}

#[test]
fn two_identical_zeros_are_not_a_scalar_in_concrete_replay() {
    let data = db(&[("t", "x int", "")]);
    let plan = count(scan("t", None));
    let call = on_empty("zero");
    let verifier = verifier(data.catalog.clone(), largest_table(&data.tables));
    let actual = rows("n", "0; 0");
    let result = verifier.spec(&call).law_holds(&plan, &call, &data.tables, &actual);
    assert_eq!(result, Ok(false));
}
