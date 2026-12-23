use sqlws_laws::shared::logic::is_false;

use crate::support::prelude::*;

fn orders() -> RelationalExpression {
    scan("orders", None)
}

fn claim(text: &str, probes: Vec<Probe>) -> Claim {
    let label =
        ClaimLabel { law: LawName::new("test"), text: text.to_owned(), part_of: None, on: None };
    Claim { label, prerequisite: None, probes }
}

fn probe(rows: RelationalExpression) -> Probe {
    Probe { rows, says: Message(Vec::new()) }
}

fn proven(max: usize) -> Outcome {
    Outcome::Proven { bound: bound(max), uses: Vec::new() }
}

fn null_amount(input: RelationalExpression) -> RelationalExpression {
    filter(input, is_null(ucol("amount")))
}

fn counted(input: RelationalExpression) -> RelationalExpression {
    let grouped = aggregate(input, vec![uref("id")], vec![agg_count_star("n")]);
    filter(grouped, gt(ucol("n"), int_lit(1)))
}

#[test]
fn probes_fill_the_witness_from_the_lowest_numbered_probe_and_count_empty_and_duplicate_inputs() {
    let catalog = tables(&[("orders", "id int not null, amount int")]);
    let law = claim("amount is never NULL", vec![probe(null_amount(orders()))]);
    let (counterexample, witness) = violated(claim_outcome(&orders(), &catalog, &[], &law, 3));
    assert_eq!(witness.probe, 0);
    assert_eq!(witness.row.cells.len(), 2, "the witness row follows the probe's columns");
    assert_eq!(witness.row.cells[1], CellValue::Null);
    assert!(
        input_table(&counterexample, "orders").rows.contains(&witness.row),
        "witness {witness:?} must be an `orders` row of {counterexample:#?}"
    );
    let axiom = claim("orders.amount is never NULL", vec![probe(null_amount(orders()))]);
    assert_eq!(claim_outcome(&orders(), &catalog, &[axiom], &law, 3), proven(3));
    let id_is_null = filter(orders(), is_null(ucol("id")));
    let probes = vec![probe(id_is_null), probe(null_amount(orders()))];
    let law = claim("id and amount are never NULL", probes);
    let (_, witness) = violated(claim_outcome(&orders(), &catalog, &[], &law, 2));
    assert_eq!(witness.probe, 1, "probe 0 can return no row because `id` is NOT NULL");

    let counted_all = aggregate(orders(), Vec::new(), vec![agg_count_star("n")]);
    let no_rows = filter(counted_all, eq(ucol("n"), int_lit(0)));
    let law = claim("the result is never empty", vec![probe(no_rows)]);
    let (counterexample, witness) = violated(claim_outcome(&orders(), &catalog, &[], &law, 3));
    assert!(input_table(&counterexample, "orders").rows.is_empty(), "{counterexample:#?}");
    assert_eq!(witness.row.cells, vec![CellValue::Int(0)]);

    let law = claim("id is unique", vec![probe(counted(orders()))]);
    let (counterexample, witness) = violated(claim_outcome(&orders(), &catalog, &[], &law, 3));
    assert_eq!(witness.row.cells[1], CellValue::Int(2));
    let id = &witness.row.cells[0];
    let ids = input_cells(&counterexample, "orders", "id");
    let holders = ids.iter().filter(|holder| *holder == id).count();
    assert_eq!(holders, 2, "two `orders` rows must hold id {id:?}: {counterexample:#?}");
    let axiom = claim("orders.id is unique", vec![probe(counted(orders()))]);
    assert_eq!(claim_outcome(&orders(), &catalog, &[axiom], &law, 3), proven(3));
}

#[test]
fn probe_literals_are_in_the_domain_and_numeric_witnesses_are_read_after_decimal_refinement() {
    let catalog = tables(&[("users", "name text")]);
    let users = || scan("users", None);
    let blocked = |input| filter(input, eq(ucol("name"), text_lit("blocked")));
    let law = claim("no user is blocked", vec![probe(blocked(users()))]);
    let (_, witness) = violated(claim_outcome(&users(), &catalog, &[], &law, 2));
    assert_eq!(witness.row.cells, vec![text_cell("blocked")]);
    let axiom = claim("users holds no blocked name", vec![probe(blocked(users()))]);
    assert_eq!(claim_outcome(&users(), &catalog, &[axiom], &law, 2), proven(2));

    let catalog = tables(&[("t", "x numeric not null")]);
    let plan = scan("t", None);
    let totals_make_one = |copies: usize| {
        let summed = aggregate(scan("t", None), Vec::new(), vec![agg_sum(uref("x"), "total")]);
        let sum_of_totals = (1..copies).fold(ucol("total"), |acc, _| add(acc, ucol("total")));
        filter(project_columns(summed, &["total"]), eq(sum_of_totals, int_lit(1)))
    };
    let thirds = claim("three totals never make 1", vec![probe(totals_make_one(3))]);
    assert_eq!(claim_outcome(&plan, &catalog, &[], &thirds, 2), proven(2), "no decimal is a third");
    let halves = claim("two totals never make 1", vec![probe(totals_make_one(2))]);
    let (_, witness) = violated(claim_outcome(&plan, &catalog, &[], &halves, 2));
    assert_eq!(witness.row.cells, vec![numeric_cell("0.5")]);
}

fn assert_no_overlap_agrees(ty: &str, rows: Vec<Row>, expected: bool) {
    let catalog = tables(&[("spans", &format!("lo {ty}, hi {ty}"))]);
    let dataset = inputs([("spans", table_rows(&["lo", "hi"], rows))]);
    let call = Call::new(LawName::new("no_overlap"))
        .with("start", Value::column("lo"))
        .with("end", Value::column("hi"));
    assert_eq!(holds_on_scan(&catalog, "spans", &call, &dataset), expected, "{dataset:?}");
}

#[test]
fn no_overlap_and_token_bounds_follow_postgres_nan_and_infinity_order() {
    let numeric_spans = |spans: [(&str, &str); 2]| {
        spans.map(|(lo, hi)| row([numeric_cell(lo), numeric_cell(hi)])).to_vec()
    };
    for (spans, expected) in [
        ([("0", "NaN"), ("5", "10")], false),
        ([("NaN", "NaN"), ("0", "10")], true),
        ([("-Infinity", "0"), ("0", "Infinity")], true),
    ] {
        assert_no_overlap_agrees("numeric", numeric_spans(spans), expected);
    }
    let at = |micros| CellValue::TimestampTz(Timestamp::from_micros(micros).expect("a timestamp"));
    let past = CellValue::TimestampTz(Timestamp::NEG_INFINITY);
    let future = CellValue::TimestampTz(Timestamp::INFINITY);
    let cases = [
        (vec![row([past.clone(), at(0)]), row([at(0), future.clone()])], true),
        (vec![row([past, future]), row([at(0), at(1)])], false),
    ];
    for (rows, expected) in cases {
        assert_no_overlap_agrees("timestamptz", rows, expected);
    }

    let catalog = tables(&[("tokens", "id int not null"), ("totals", "amount numeric")]);
    let cases = [
        ("at_most_once", "-Infinity", true),
        ("at_least_once", "-Infinity", false),
        ("at_least_once", "Infinity", true),
        ("at_most_once", "Infinity", false),
        ("at_most_once", "NaN", false),
    ];
    for (law, amount, holds) in cases {
        let totals = table_rows(&["amount"], vec![row([numeric_cell(amount)])]);
        let dataset = inputs([("tokens", rows("id", "1")), ("totals", totals)]);
        let call = Call::new(LawName::new(law))
            .with("input_table", Value::table("tokens"))
            .with("output_column", Value::column("amount"));
        let outcome = pinned_outcome(&catalog, &scan("totals", None), &call, &dataset, 1);
        let proven = violation_up_to(outcome.clone(), 1).is_none();
        assert_eq!(proven, holds, "{law} over one token and SUM(amount) = {amount}: {outcome:#?}");
    }
}

#[test]
fn an_axiom_on_one_row_refuses_the_rows_on_which_its_condition_always_raises() {
    let catalog = tables(&[("t", "q numeric, flag bool")]);
    let rows = |predicate| vec![probe(scan_where("t", predicate))];
    let (q, flag) = (|| ucol("q"), || ucol("flag"));
    let is = |value: &str| eq(q(), numeric_lit(value));
    let two_digits = || {
        let typmod = NumericTypmod::new(2, 0).expect("a valid typmod");
        gt(unary(UnaryOp::CastToNumeric(typmod), q()), int_lit(0))
    };
    let whole = || gt(unary(UnaryOp::CastToInt, q()), int_lit(0));
    let skipped = || or(flag(), two_digits());
    let cases = [
        ("the cast overflows", two_digits(), is("1000"), false),
        ("the cast fits", two_digits(), is("10"), true),
        ("the cast fits and the condition is false", two_digits(), is("-1"), false),
        ("a cast of NULL is NULL", two_digits(), is_null(q()), true),
        ("numeric(2,0) stores NaN", two_digits(), is("NaN"), true),
        ("int stores no NaN", whole(), is("NaN"), false),
        ("the operand of NOT", unary(UnaryOp::Not, two_digits()), is("1000"), false),
        ("the operand of IS NULL", is_null(two_digits()), is("1000"), false),
        ("OR can skip the cast", skipped(), and(flag(), is("1000")), true),
        ("NULL folds the comparison", eq(whole(), null_lit()), is("NaN"), true),
        ("NaN is above every number", gt(q(), int_lit(0)), is("NaN"), true),
    ];
    for (name, condition, row, allowed) in cases {
        let axiom = claim("the condition", rows(is_false(condition).into_expression()));
        let absent = claim("the row is absent", rows(row));
        let outcome = claim_outcome(&scan("t", None), &catalog, &[axiom], &absent, 2);
        let found = violation_up_to(outcome.clone(), 2).is_some();
        assert_eq!(found, allowed, "{name}: {outcome:#?}");
    }
}

#[test]
fn an_axiom_on_one_row_keeps_the_rows_on_which_postgres_can_skip_an_out_of_range_time() {
    let catalog = tables(&[("t", "length text, starts timestamptz, ends timestamptz")]);
    let rows = |predicate| vec![probe(scan_where("t", predicate))];
    let an_hour_after = |at| {
        let hour = TimeStep::AddMicros(3_600_000_000);
        unary(UnaryOp::Time(TimeOp::Map(hour.into())), at)
    };
    let one_hour = || eq(ucol("ends"), an_hour_after(ucol("starts")));
    let condition = || or(neq(ucol("length"), text_lit("1h")), one_hour());
    let row = |length: &str, starts, ends| {
        let starts = eq(ucol("starts"), timestamptz_lit(starts));
        let ends = eq(ucol("ends"), timestamptz_lit(ends));
        and(eq(ucol("length"), text_lit(length)), and(starts, ends))
    };
    let unknown_start = and(eq(ucol("length"), text_lit("1h")), is_null(ucol("starts")));
    let (ten, eleven) = (civil_timestamp(2024, 1, 1, 10), civil_timestamp(2024, 1, 1, 11));
    let (last, infinity) = (Timestamp::MAX, Timestamp::INFINITY);
    let cases = [
        ("the condition is true", row("1h", ten, eleven), true),
        ("the condition is false", row("1h", ten, ten), false),
        ("another length", row("1d", ten, ten), true),
        ("OR can skip the addition", row("1d", last, infinity), true),
        ("the addition is out of range", row("1h", last, infinity), false),
        ("infinity stays infinite", row("1h", infinity, infinity), true),
        ("NULL is not false", unknown_start, true),
    ];
    for (name, row, allowed) in cases {
        let axiom = claim("the condition", rows(is_false(condition()).into_expression()));
        let absent = claim("the row is absent", rows(row));
        let outcome = claim_outcome(&scan("t", None), &catalog, &[axiom], &absent, 2);
        let found = violation_up_to(outcome.clone(), 2).is_some();
        assert_eq!(found, allowed, "{name}: {outcome:#?}");
    }
}

#[test]
fn an_axiom_that_no_row_can_break_refuses_no_row() {
    let catalog = tables(&[("t", "q numeric")]);
    let two_digits =
        unary(UnaryOp::CastToNumeric(NumericTypmod::new(2, 0).expect("a valid typmod")), ucol("q"));
    let broken = scan_where("t", is_false(gt(two_digits, int_lit(0))).into_expression());
    let predicate = ScalarExpression::Literal(Literal::Bool(false));
    let never = RelationalExpression::Filter { input: Box::new(broken), predicate };
    let axiom = claim("nothing", vec![probe(never)]);
    let absent = claim("no 1000", vec![probe(scan_where("t", eq(ucol("q"), numeric_lit("1000"))))]);
    let outcome = claim_outcome(&scan("t", None), &catalog, &[axiom], &absent, 2);
    assert!(violation_up_to(outcome.clone(), 2).is_some(), "{outcome:#?}");
}
