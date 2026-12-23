use crate::support::prelude::*;

fn t(columns: &str, max_bound: usize) -> Verifier {
    verifier(tables(&[("t", columns)]), max_bound)
}

fn not_nan(column: &str) -> ScalarExpression {
    neq(ucol(column), numeric_lit("NaN"))
}

fn x() -> ScalarExpression {
    ucol("x")
}

fn marker(input: RelationalExpression) -> RelationalExpression {
    project(input, vec![(typed_null_lit(SqlType::Int), "marker")])
}

fn row_satisfying(columns: &str, predicate: ScalarExpression) -> Option<Counterexample> {
    t(columns, 2).find_violation(&marker(scan_where("t", predicate)), &not_null_law("marker"))
}

fn t_cells(cx: &Counterexample, column: &str) -> Vec<CellValue> {
    input_cells(cx, "t", column)
}

#[test]
fn typmods_store_rounded_fitting_values_and_nan_above_them_and_only_unconstrained_infinities() {
    for (columns, limit) in
        [("x numeric(5,0) not null", "99999"), ("x numeric(10,2) not null", "99999999.99")]
    {
        let cx =
            row_satisfying(columns, gt(x(), numeric_lit(limit))).expect("NaN exceeds the limit");
        assert!(t_cells(&cx, "x").contains(&numeric_cell("NaN")), "{cx:?}");
        let finite_above = and(gt(x(), numeric_lit(limit)), not_nan("x"));
        assert!(row_satisfying(columns, finite_above).is_none());
    }
    let infinite = or(eq(x(), numeric_lit("Infinity")), eq(x(), numeric_lit("-Infinity")));
    assert!(row_satisfying("x numeric(5,0) not null", infinite.clone()).is_none());
    let cx = row_satisfying("x numeric not null", infinite)
        .expect("unconstrained numeric stores infinities");
    let infinities = [numeric_cell("Infinity"), numeric_cell("-Infinity")];
    assert!(t_cells(&cx, "x").iter().any(|cell| infinities.contains(cell)), "{cx:?}");

    let rounded = "x numeric(2,-3) not null";
    let x_is = |value: &str| eq(x(), numeric_lit(value));
    let nonzero_above_minus_1000 = and(neq(x(), numeric_lit("0")), gt(x(), numeric_lit("-1000")));
    let not_multiple = and(nonzero_above_minus_1000, lt(x(), numeric_lit("1000")));
    assert!(row_satisfying(rounded, not_multiple).is_none());
    assert!(row_satisfying(rounded, and(gte(x(), numeric_lit("100000")), not_nan("x"))).is_none());
    assert!(row_satisfying(rounded, x_is("12500")).is_none());
    let cx = row_satisfying(rounded, x_is("-99000")).expect("-99000");
    assert!(t_cells(&cx, "x").contains(&numeric_cell("-99000")));
    let fractions = "x numeric(3,5) not null";
    let too_large = and(gte(x(), numeric_lit("0.01")), not_nan("x"));
    assert!(row_satisfying(fractions, too_large).is_none());
    assert!(row_satisfying(fractions, x_is("0.000001")).is_none());
    let cx = row_satisfying(fractions, x_is("0.00999")).expect("fits");
    assert!(t_cells(&cx, "x").contains(&numeric_cell("0.00999")));
}

#[test]
fn numeric_arithmetic_and_sums_propagate_null_and_reach_nan_only_by_nan_or_opposite_infinities() {
    let columns = "x numeric not null, y numeric not null";
    let opposite = and(eq(x(), numeric_lit("Infinity")), eq(ucol("y"), numeric_lit("-Infinity")));
    let not_nan_sum = neq(add(x(), ucol("y")), numeric_lit("NaN"));
    assert!(row_satisfying(columns, and(opposite, not_nan_sum)).is_none());
    let same_infinities = and(eq(x(), numeric_lit("Infinity")), eq(ucol("y"), x()));
    let not_nan_difference = neq(sub(x(), ucol("y")), numeric_lit("NaN"));
    assert!(row_satisfying(columns, and(same_infinities, not_nan_difference)).is_none());
    let nan_sum = and(eq(add(x(), ucol("y")), numeric_lit("NaN")), and(not_nan("x"), not_nan("y")));
    let cx = row_satisfying(columns, nan_sum).expect("opposite infinities sum to NaN");
    let pairs: Vec<_> = t_cells(&cx, "x").into_iter().zip(t_cells(&cx, "y")).collect();
    let (inf, neg_inf) = (numeric_cell("Infinity"), numeric_cell("-Infinity"));
    let opposite_pairs = [(inf.clone(), neg_inf.clone()), (neg_inf, inf)];
    assert!(pairs.iter().any(|pair| opposite_pairs.contains(pair)), "{cx:?}");

    let nullable = t("x numeric", 2);
    let sum_x = aggregate(scan("t", None), Vec::new(), vec![agg_sum(uref("x"), "total")]);
    let cx = nullable
        .find_violation(&sum_x, &not_null_law("total"))
        .expect("SUM over zero non-NULL rows is NULL");
    assert!(t_cells(&cx, "x").iter().all(CellValue::is_null), "{cx:?}");
    assert_eq!(cx.output.rows, [row([CellValue::Null])]);
    let nan_total = marker(filter(sum_x, eq(ucol("total"), numeric_lit("NaN"))));
    let law = not_null_law("marker");
    let cx = nullable.find_violation(&nan_total, &law).expect("a NaN SUM is reachable");
    let xs = t_cells(&cx, "x");
    let has = |text: &str| xs.contains(&numeric_cell(text));
    assert!(has("NaN") || (has("Infinity") && has("-Infinity")), "{cx:?}");
    let cx =
        t("x numeric(10,2)", 2).find_violation(&nan_total, &law).expect("NaN cell reaches SUM");
    assert!(t_cells(&cx, "x").contains(&numeric_cell("NaN")), "{cx:?}");

    let items =
        vec![(add(ucol("x"), int_lit(1)), "total"), (unary(UnaryOp::Neg, ucol("x")), "negated")];
    let plan = project(scan("t", None), items);
    let cx = nullable.find_violation(&plan, &not_null_law("total")).expect("NULL + 1 is NULL");
    assert!(t_cells(&cx, "x").contains(&CellValue::Null), "{cx:?}");
    assert!(column_cells(&cx.output, "total").contains(&CellValue::Null));
    t("x numeric not null", 2).proves(&plan, &not_null_law("negated"));
}

#[test]
fn numerics_stay_duplicates_until_distinct_and_nan_equals_nan_in_unique_group_by_and_join_keys() {
    let law = unique_law(&["x"], true);
    let columns = "x numeric(5,2) not null";
    let projected = project_columns(scan("t", None), &["x"]);
    let cx = t(columns, 2).find_violation(&projected, &law).expect("duplicates");
    let xs = column_cells(&cx.output, "x");
    assert_eq!(xs.len(), 2, "{cx:?}");
    assert_eq!(xs[0], xs[1]);
    t(columns, 3).proves(&distinct(projected), &law);

    for (value, columns) in [
        ("NaN", "x numeric not null"),
        ("1", "x numeric(5,2) not null"),
        ("Infinity", "x numeric not null"),
    ] {
        let plan = project_columns(scan_where("t", eq(ucol("x"), numeric_lit(value))), &["x"]);
        let cx = t(columns, 2).find_violation(&plan, &law).expect("duplicate rows");
        assert_eq!(column_cells(&cx.output, "x"), vec![numeric_cell(value), numeric_cell(value)]);
        t(columns, 3).with(vec![unique_axiom("t", &["x"], true)]).proves(&plan, &law);
    }
    let nan_rows = scan_where("t", eq(ucol("x"), numeric_lit("NaN")));
    let grouped = aggregate(nan_rows.clone(), vec![uref("x")], vec![agg_count_star("n")]);
    let collapsed = distinct(project_columns(nan_rows, &["x"]));
    for plan in [grouped, collapsed] {
        t("x numeric", 3).proves(&plan, &unique_law(&["x"], false));
    }
    let on = eq(qcol("a", "x"), qcol("b", "x"));
    let self_join = join(JoinKind::Left, scan("t", Some("a")), scan("t", Some("b")), on);
    let matched = filter(self_join, is_not_null(qcol("a", "x")));
    let plan = project(matched, vec![(qcol("a", "x"), "ax"), (qcol("b", "x"), "bx")]);
    t("x numeric", 2).proves(&plan, &not_null_law("bx"));
}

#[test]
fn foreign_keys_between_numeric_columns_match_nan_and_equal_decimals() {
    let children_left_join_parents =
        join(JoinKind::Left, scan("c", None), scan("p", None), eq(qcol("c", "y"), qcol("p", "x")));
    let matched = filter(children_left_join_parents, is_not_null(qcol("c", "y")));
    let plan = project(matched, vec![(qcol("p", "x"), "parent")]);
    let law = not_null_law("parent");
    let unconstrained =
        verifier(tables(&[("p", "x numeric(5,2) not null"), ("c", "y numeric")]), 2);
    unconstrained.with(vec![fk_axiom("c", "y", "p", "x")]).proves(&plan, &law);
    let cx = unconstrained.find_violation(&plan, &law).expect("no FK, no parent");
    assert!(!cx.output.rows.is_empty());
}

#[test]
fn non_decimal_models_are_refined_to_postgresql_decimals() {
    let copies_of_x_sum_to_one = |copies: usize| {
        let sum = (1..copies).fold(ucol("x"), |acc, _| add(acc, ucol("x")));
        project_columns(scan_where("t", eq(sum, int_lit(1))), &["y"])
    };
    let numeric = t("x numeric not null, y int", 2);
    let law = not_null_law("y");
    numeric.proves(&copies_of_x_sum_to_one(3), &law);
    let cx = numeric.find_violation(&copies_of_x_sum_to_one(2), &law).expect("x = 0.5");
    assert!(t_cells(&cx, "x").contains(&numeric_cell("0.5")), "{cx:?}");
    t("x numeric(10,2) not null, y int", 2).proves(&copies_of_x_sum_to_one(3), &law);
}

#[test]
fn int_and_numeric_mixes_compare_after_promotion_and_sum_exactly() {
    let columns = "qty int not null, price numeric(5,2) not null";
    let between = |upper: i64| {
        let price_above =
            and(gt(ucol("qty"), ucol("price")), gt(ucol("price"), numeric_lit("2.5")));
        and(price_above, lt(ucol("qty"), int_lit(upper)))
    };
    assert!(row_satisfying(columns, between(3)).is_none());
    let cx = row_satisfying(columns, between(4)).expect("qty = 3, price in (2.5, 3)");
    assert!(t_cells(&cx, "qty").contains(&CellValue::Int(3)), "{cx:?}");

    let qty = t("qty int", 2);
    let shifted =
        |offset: &str| project(scan("t", None), vec![(add(ucol("qty"), numeric_lit(offset)), "q")]);
    let law = preserves_sum_law("t", "qty", "q");
    qty.proves(&shifted("0.00"), &law);
    let cx = qty.find_violation(&shifted("0.5"), &law).expect("+0.5 changes the sum");
    assert!(t_cells(&cx, "qty").iter().any(|cell| !cell.is_null()), "{cx:?}");
}

#[test]
fn grouped_numeric_sums_preserve_the_total_with_nan_and_infinities_and_match_the_smt2_snapshot() {
    let columns = "k int, amount numeric";
    let grouped =
        aggregate(scan("t", None), vec![uref("k")], vec![agg_sum(uref("amount"), "total")]);
    let law = preserves_sum_law("t", "amount", "total");
    t(columns, 3).proves(&grouped, &law);
    let positive_rows = scan_where("t", gt(ucol("amount"), numeric_lit("0")));
    let positive = project(positive_rows, vec![(ucol("amount"), "total")]);
    let cx = t(columns, 2).find_violation(&positive, &law).expect("dropping rows changes SUM");
    assert!(!input_table(&cx, "t").rows.is_empty());
    let orders = tables(&[("orders", "customer_id int, amount numeric(10,2), fee numeric")]);
    let total = vec![agg_sum(uref("amount"), "total")];
    let grouped = aggregate(rename(scan("orders", None), "o"), vec![uref("customer_id")], total);
    let law = preserves_sum_law("orders", "amount", "total");
    let snapshot = "numeric__grouped_sum_preserves_sum_bound2";
    verifier(orders, 2).assert_smt2_snapshot(&grouped, &law, snapshot);
}

#[test]
fn opposite_infinities_in_two_inputs_make_the_input_total_nan() {
    let catalog = || tables(&[("a", "x numeric not null"), ("b", "x numeric not null")]);
    let total = |table| {
        let sum = aggregate(scan(table, None), Vec::new(), vec![agg_sum(uref("x"), table)]);
        project(sum, vec![(bin(BinaryOp::Coalesce, ucol(table), numeric_lit("0")), table)])
    };
    let totals = join(JoinKind::Inner, total("a"), total("b"), eq(int_lit(1), int_lit(1)));
    let added = |input| project(input, vec![(add(ucol("a"), ucol("b")), "total")]);
    let more = Input {
        table: TableRef { schema: Some(SchemaName::public()), name: RelationName::new("b") },
        column: Some(ColumnName::new("x")),
    };
    let law = preserves_sum_law("a", "x", "total").with("more_inputs", Value::Inputs(vec![more]));
    verifier(catalog(), 2).proves(&added(totals.clone()), &law);

    let differs = |table, infinity| neq(ucol(table), numeric_lit(infinity));
    let not_opposite = or(differs("a", "Infinity"), differs("b", "-Infinity"));
    let (cx, witness) = verifier(catalog(), 1)
        .violation(&added(filter(totals, not_opposite)), &law)
        .expect("the filter drops the total only when it is NaN");
    assert_eq!(input_cells(&cx, "a", "x"), [numeric_cell("Infinity")]);
    assert_eq!(input_cells(&cx, "b", "x"), [numeric_cell("-Infinity")]);
    assert!(witness.row.cells.contains(&numeric_cell("NaN")), "{witness:?}");
}

fn y() -> ScalarExpression {
    ucol("y")
}

fn products_of_x_and_y() -> RelationalExpression {
    project(scan("t", None), vec![(mul(x(), y()), "p")])
}

#[test]
fn products_reach_both_verdicts_at_bound_three_for_every_operand_type() {
    let three_large_products = |column_limit: i64| {
        let totals = vec![agg_count_star("n"), agg_sum(uref("p"), "total")];
        let summed = aggregate(products_of_x_and_y(), Vec::new(), totals);
        let large = and(gte(ucol("n"), int_lit(3)), gt(ucol("total"), int_lit(column_limit)));
        marker(filter(summed, large))
    };
    for columns in [
        "x int not null, y int not null",
        "x int not null, y numeric(10,2) not null",
        "x numeric(10,2) not null, y numeric(10,2) not null",
        "x numeric not null, y numeric not null",
    ] {
        let bound_three = t(columns, 3);
        let products = products_of_x_and_y();
        bound_three.proves(&products, &not_null_law("p"));
        bound_three.proves(&distinct(products.clone()), &unique_law(&["p"], false));
        let negative_squares = scan_where("t", lt(mul(x(), x()), int_lit(0)));
        bound_three.proves(&marker(negative_squares), &not_null_law("marker"));

        let sql = r#"SELECT "x" * "y" AS "p" FROM "public"."t""#;
        bound_three.violates(&products, &preserves_sum_law("t", "x", "p"), sql);
        let cx = bound_three.violates(&products, &unique_law(&["p"], false), sql);
        assert_eq!(input_table(&cx, "t").rows.len(), 2, "{columns}: {cx:?}");
        let plan = three_large_products(100);
        let law = not_null_law("marker");
        t(columns, 2).proves(&plan, &law);
        let cx = bound_three.violates(&plan, &law, &render_sql(&plan));
        assert_eq!(input_table(&cx, "t").rows.len(), 3, "{columns}: {cx:?}");
    }
}

#[test]
fn products_are_null_for_a_null_operand_and_not_finite_for_nan_or_an_infinity() {
    let nullable = t("x int, y numeric not null", 2);
    let cx = nullable
        .find_violation(&products_of_x_and_y(), &not_null_law("p"))
        .expect("NULL * y is NULL");
    assert!(t_cells(&cx, "x").contains(&CellValue::Null), "{cx:?}");
    let zero_times_null = scan_where("t", and(is_null(x()), is_not_null(mul(int_lit(0), x()))));
    nullable.proves(&marker(zero_times_null), &not_null_law("marker"));

    let columns = "x numeric not null, y int not null";
    let product_where =
        |operand: ScalarExpression| project(scan_where("t", operand), vec![(mul(x(), y()), "p")]);
    let infinite = eq(x(), numeric_lit("Infinity"));
    for (sign, product) in [
        (lt(y(), int_lit(0)), "-Infinity"),
        (eq(y(), int_lit(0)), "NaN"),
        (gt(y(), int_lit(0)), "Infinity"),
    ] {
        let plan = product_where(and(infinite.clone(), sign));
        let cx = t(columns, 2).find_violation(&plan, &finite_law("p")).expect("not finite");
        assert_eq!(column_cells(&cx.output, "p"), [numeric_cell(product)], "{cx:?}");
    }
    let finite_operand = product_where(and(not_nan("x"), lt(x(), numeric_lit("Infinity"))));
    let above = filter(finite_operand, gt(ucol("p"), numeric_lit("-Infinity")));
    let positive = filter(above, lt(ucol("p"), numeric_lit("Infinity")));
    t(columns, 3).proves(&positive, &finite_law("p"));
}

#[test]
fn scaling_by_a_constant_preserves_the_sum_only_for_one() {
    let scaled = |factor| project(scan("t", None), vec![(mul(x(), factor), "p")]);
    let law = preserves_sum_law("t", "x", "p");
    for columns in ["x int", "x numeric(10,2)", "x numeric"] {
        t(columns, 3).proves(&scaled(int_lit(1)), &law);
        t(columns, 3).proves(&scaled(numeric_lit("1")), &law);
        let sql = r#"SELECT "x" * 2 AS "p" FROM "public"."t""#;
        t(columns, 3).violates(&scaled(int_lit(2)), &law, sql);
    }
}

#[test]
fn products_that_postgresql_may_round_are_never_falsely_proven() {
    let columns = "x numeric not null, y numeric not null";
    let law = not_null_law("marker");
    let rows_where = |predicate| marker(scan_where("t", predicate));
    let squared = || mul(x(), x());
    let zero = || int_lit(0);
    let vanishing = and(eq(squared(), zero()), neq(x(), zero()));
    for predicate in [vanishing.clone(), eq(squared(), int_lit(2))] {
        let plan = rows_where(predicate);
        let (spec, _) = t(columns, 3).spec(&law).bind_one(&plan);
        let outcome = verify(&plan, &spec);
        assert!(matches!(outcome, Err(SolverError::Inconclusive { .. })), "{outcome:?}");
    }
    for predicate in [vanishing, eq(squared(), int_lit(2))] {
        assert!(row_satisfying("x numeric(10,2) not null", predicate).is_none());
    }
    let quarter = eq(squared(), numeric_lit("0.25"));
    let cx = row_satisfying(columns, quarter).expect("0.5 * 0.5 = 0.25");
    let halves = [numeric_cell("0.5"), numeric_cell("-0.5")];
    assert!(t_cells(&cx, "x").iter().any(|cell| halves.contains(cell)), "{cx:?}");
}

fn to_int(expr: ScalarExpression) -> ScalarExpression {
    unary(UnaryOp::CastToInt, expr)
}

fn to_numeric(precision: u16, scale: i16, expr: ScalarExpression) -> ScalarExpression {
    let typmod = NumericTypmod::new(precision, scale).expect("a valid typmod");
    unary(UnaryOp::CastToNumeric(typmod), expr)
}

fn projected(expr: ScalarExpression) -> RelationalExpression {
    project(scan("t", None), vec![(expr, "v")])
}

fn verdict(
    checked: &Verifier,
    plan: &RelationalExpression,
    law: &Call,
) -> Result<Vec<ClaimResult>, SolverError> {
    let (spec, _) = checked.spec(law).bind_one(plan);
    verify(plan, &spec)
}

fn assert_only_cast_errors(checked: &Verifier, plan: &RelationalExpression, law: &Call) {
    let result = verdict(checked, plan, law);
    let Err(SolverError::Inconclusive { reason }) = &result else {
        panic!("expected an inconclusive check, got {result:?}");
    };
    assert!(reason.contains("rounding cast"), "{reason}");
}

#[test]
fn casts_round_half_away_from_zero_on_stored_rows_and_keep_null() {
    let columns = "x numeric not null";
    for (value, rounded, neighbour) in [("2.5", 3, 2), ("-2.5", -3, -2), ("2.4", 2, 3)] {
        let cast_to =
            |expected| and(eq(x(), numeric_lit(value)), eq(to_int(x()), int_lit(expected)));
        let cx = row_satisfying(columns, cast_to(rounded)).expect("the rounded value");
        assert!(t_cells(&cx, "x").contains(&numeric_cell(value)), "{cx:?}");
        assert!(
            row_satisfying(columns, cast_to(neighbour)).is_none(),
            "{value} is not {neighbour}"
        );
    }
    let whole = projected(to_int(x()));
    let not_null = not_null_law("v");
    let cx = t("x numeric(5,2)", 2).find_violation(&whole, &not_null).expect("a NULL");
    assert_eq!(column_cells(&cx.output, "v"), vec![CellValue::Null], "{cx:?}");
    t("x numeric(5,2) not null", 2).proves(&whole, &not_null);
    t("x numeric not null", 2).proves(&whole, &not_null);
}

#[test]
fn rows_that_differ_can_become_duplicates_after_rounding() {
    let columns = "x numeric(4,2) not null";
    let distinct_rows = t(columns, 2).with(vec![unique_axiom("t", &["x"], false)]);
    let law = unique_law(&["v"], false);
    for cast in [to_int(x()), to_numeric(3, 1, x())] {
        let cx = distinct_rows.find_violation(&projected(cast), &law).expect("two equal rows");
        let (inputs, outputs) = (t_cells(&cx, "x"), column_cells(&cx.output, "v"));
        assert_ne!(inputs[0], inputs[1], "{cx:?}");
        assert_eq!(outputs[0], outputs[1], "{cx:?}");
    }
    distinct_rows.proves(&projected(to_numeric(6, 3, x())), &law);
    distinct_rows.proves(&projected(to_numeric(4, 2, x())), &law);
}

#[test]
fn a_violation_reports_a_database_on_which_every_rounding_cast_succeeds() {
    let nullable = t("x numeric, y numeric", 2);
    let law = not_null_law("v");
    let casts = [to_int(x()), to_numeric(3, 2, x())];
    for cast in casts {
        let items = vec![(ucol("y"), "v"), (cast, "rounded")];
        let plan = project(scan("t", None), items);
        let cx = nullable.find_violation(&plan, &law).expect("y can be NULL");
        let spec = nullable.spec(&law);
        assert_eq!(spec.law_holds_on(&plan, &law, &cx), Ok(false), "{cx:?}");
        for cell in t_cells(&cx, "x") {
            let raises = ["Infinity", "-Infinity"].map(numeric_cell).contains(&cell);
            assert!(!raises, "{cx:?}");
        }
    }
}

#[test]
fn a_law_that_breaks_only_where_a_cast_raises_is_inconclusive() {
    let law = not_null_law("v");
    let columns = "x numeric not null, v int";
    let raising = [
        (eq(x(), numeric_lit("NaN")), to_int(x())),
        (eq(x(), numeric_lit("Infinity")), to_int(x())),
        (eq(x(), numeric_lit("-Infinity")), to_numeric(3, 2, x())),
        (eq(x(), numeric_lit("9.995")), to_numeric(3, 2, x())),
        (eq(x(), numeric_lit("-9.995")), to_numeric(3, 2, x())),
    ];
    for (reached, cast) in raising {
        let items = vec![(ucol("v"), "v"), (cast, "rounded")];
        let plan = project(scan_where("t", reached), items);
        assert_only_cast_errors(&t(columns, 2), &plan, &law);
    }
    let held = [
        (eq(x(), numeric_lit("NaN")), to_numeric(3, 2, x())),
        (eq(x(), numeric_lit("9.994")), to_numeric(3, 2, x())),
        (eq(x(), numeric_lit("-9.994")), to_numeric(3, 2, x())),
    ];
    for (reached, cast) in held {
        let items = vec![(ucol("v"), "v"), (cast, "rounded")];
        let plan = project(scan_where("t", reached), items);
        assert!(t(columns, 2).find_violation(&plan, &law).is_some());
    }
    let not_finite = and(eq(x(), numeric_lit("NaN")), is_not_null(to_int(x())));
    let plan = project_columns(scan_where("t", not_finite), &["v"]);
    assert_only_cast_errors(&t(columns, 2), &plan, &law);
    let finite = axiom_on(&finite_law("x"), &TableName::public("t"));
    t(columns, 2).with(vec![finite]).proves(&plan, &law);
}

#[test]
fn a_proof_covers_queries_that_postgresql_can_answer_by_skipping_a_cast() {
    let columns = "x numeric not null, y int not null";
    let skipped = and(neq(ucol("y"), ucol("y")), gt(to_int(x()), int_lit(0)));
    let no_rows = marker(scan_where("t", skipped));
    t(columns, 2).proves(&no_rows, &not_null_law("marker"));
    let first = bin(BinaryOp::Coalesce, ucol("y"), to_int(x()));
    t(columns, 2).proves(&projected(first), &not_null_law("v"));
    let either = or(eq(ucol("y"), int_lit(1)), gt(to_int(x()), int_lit(0)));
    let cx = row_satisfying(columns, either).expect("a row with y = 1");
    assert!(!t_cells(&cx, "x").contains(&numeric_cell("NaN")), "{cx:?}");
}

#[test]
fn a_raising_cast_in_a_join_condition_or_a_sort_key_counts_for_the_rows_it_reads() {
    let law = not_null_law("v");
    let catalog = tables(&[("a", "x numeric not null, v int"), ("b", "y int not null")]);
    let nan = || scan_where("a", eq(x(), numeric_lit("NaN")));
    let on = eq(to_int(qcol("a", "x")), qcol("b", "y"));
    let checked = verifier(catalog, 2);
    let left = |on| {
        let joined = join(JoinKind::Left, nan(), scan("b", None), on);
        project(joined, vec![(qcol("a", "v"), "v")])
    };
    assert_only_cast_errors(&checked, &left(on.clone()), &law);
    let both_sides = eq(to_int(add(qcol("a", "x"), qcol("b", "y"))), int_lit(1));
    let cx = checked
        .find_violation(&left(both_sides), &law)
        .expect("without rows in b no pair reaches the cast");
    assert!(input_table(&cx, "b").rows.is_empty(), "{cx:?}");
    let inner = join(JoinKind::Inner, nan(), scan("b", None), on);
    assert_only_cast_errors(&checked, &project(inner, vec![(qcol("a", "v"), "v")]), &law);
    let key =
        OrderKey { expr: to_int(x()), direction: SortDirection::Asc, nulls: NullPlacement::Last };
    let limit = OrderedLimit { id: LimitId(0), partition: Vec::new(), count: 1, keys: vec![key] };
    let top = RelationalExpression::Limit { input: Box::new(nan()), limit };
    assert_only_cast_errors(&checked, &project_columns(top, &["v"]), &law);
}

#[test]
fn a_raising_cast_counts_for_the_rows_that_limit_removes_and_for_constants() {
    let columns = "id int not null, x numeric not null";
    let row_is = |id, value| and(eq(ucol("id"), int_lit(id)), eq(x(), numeric_lit(value)));
    let limited = |second| {
        let two_rows = scan_where("t", or(row_is(1, "1"), row_is(2, second)));
        let key = OrderKey {
            expr: ucol("id"),
            direction: SortDirection::Asc,
            nulls: NullPlacement::Last,
        };
        let limit =
            OrderedLimit { id: LimitId(0), partition: Vec::new(), count: 1, keys: vec![key] };
        RelationalExpression::Limit { input: Box::new(two_rows), limit }
    };
    let checked = t(columns, 2).with(vec![unique_axiom("t", &["id"], false)]);
    let count = Call::new(LawName::new("preserves_count"))
        .with("input_table", Value::table("t"))
        .with("input_schema", Value::Schema(SchemaName::public()));
    let every_row = count.clone().with("filtered", Value::Flag(true));
    let whole = || vec![(to_int(x()), "whole")];
    assert_only_cast_errors(&checked, &project(limited("NaN"), whole()), &every_row);
    let cx = checked.find_violation(&project(limited("2.5"), whole()), &every_row);
    assert_eq!(t_cells(&cx.expect("the limit removes a row"), "id").len(), 2);

    let too_large = to_numeric(3, 0, add(numeric_lit("1000"), int_lit(1)));
    let no_row = project(scan_where("t", bool_lit(false)), vec![(too_large, "v")]);
    assert_only_cast_errors(&t(columns, 2), &no_row, &count);
}

#[test]
fn casts_to_a_scale_that_a_column_already_fits_keep_its_total() {
    let columns = "x numeric(10,2) not null";
    let law = preserves_sum_law("t", "x", "total");
    let sum = || aggregate(scan("t", None), Vec::new(), vec![agg_sum(uref("x"), "total")]);
    for (precision, scale) in [(12, 2), (14, 4)] {
        let cast = to_numeric(precision, scale, ucol("total"));
        t(columns, 3).proves(&project(sum(), vec![(cast, "total")]), &law);
    }
    let cast = to_numeric(12, 1, ucol("total"));
    let cx = t(columns, 3).find_violation(&project(sum(), vec![(cast, "total")]), &law);
    assert!(cx.is_some(), "a cast to fewer digits changes a total");
}

#[test]
fn a_rounding_cast_leaves_the_first_search_as_the_dumped_constraints() {
    let columns = "x numeric(5,2) not null, v int";
    let law = not_null_law("v");
    let plain = project_columns(scan("t", None), &["v"]);
    let items = vec![(ucol("v"), "v"), (to_int(x()), "rounded")];
    let rounded = project(scan("t", None), items);
    let dumps = [&plain, &rounded].map(|plan| t(columns, 2).smt2(plan, &law));
    assert_eq!(dumps[0], dumps[1], "an output that no law reads adds no constraint");
}
