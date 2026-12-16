use sqlws_ir::{
    BinaryOp, CellValue, ColumnDef, Counterexample, JoinKind, RelationalExpression,
    ScalarExpression, SqlType, UnaryOp, validate_plan,
};

use crate::support::assert::{Verifier, assert_smt2_snapshot, law_smt2, verifier};
use crate::support::dsl::{
    add, agg_count_star, agg_sum, aggregate, and, bin, catalog, column_cells, distinct, eq, filter,
    fk_axiom, gt, gte, input_table, int_lit, is_not_null, join, lt, neq, not_null_col,
    not_null_law, null_col, numeric_cell, numeric_col, numeric_lit, numeric_typmod_col, or,
    preserves_sum_law, project, project_columns, qcol, rename, scan, scan_where, table_catalog,
    table_schema, typed_null_lit, ucol, unary, unique_axiom, unique_law, uref,
};

fn t(columns: Vec<ColumnDef>, max_bound: usize) -> Verifier {
    verifier(table_catalog("t", columns), max_bound)
}

fn not_nan(column: &str) -> ScalarExpression {
    neq(ucol(column), numeric_lit("NaN"))
}

fn marker(input: RelationalExpression) -> RelationalExpression {
    project(input, vec![(typed_null_lit(SqlType::Int), "marker")])
}

fn row_satisfying(columns: Vec<ColumnDef>, predicate: ScalarExpression) -> Option<Counterexample> {
    t(columns, 2).find_violation(&marker(scan_where("t", predicate)), &not_null_law("marker"))
}

fn t_cells(cx: &Counterexample, column: &str) -> Vec<CellValue> {
    column_cells(input_table(cx, "t"), column)
}

#[test]
fn typmods_store_nan_above_every_finite_value_but_only_unconstrained_numerics_store_infinities() {
    for (precision, scale, limit) in [(5, 0, "99999"), (10, 2, "99999999.99")] {
        let columns = vec![numeric_typmod_col("x", false, precision, scale)];
        let above_limit = gt(ucol("x"), numeric_lit(limit));
        let cx = row_satisfying(columns.clone(), above_limit).expect("NaN exceeds the limit");
        assert!(t_cells(&cx, "x").contains(&numeric_cell("NaN")), "{cx:?}");
        let finite_above = and(gt(ucol("x"), numeric_lit(limit)), not_nan("x"));
        assert!(row_satisfying(columns, finite_above).is_none());
    }

    let infinite =
        or(eq(ucol("x"), numeric_lit("Infinity")), eq(ucol("x"), numeric_lit("-Infinity")));
    let typmod = vec![numeric_typmod_col("x", false, 5, 0)];
    assert!(row_satisfying(typmod, infinite.clone()).is_none());
    let cx = row_satisfying(vec![numeric_col("x", false)], infinite)
        .expect("unconstrained numeric stores infinities");
    let infinities = [numeric_cell("Infinity"), numeric_cell("-Infinity")];
    assert!(t_cells(&cx, "x").iter().any(|cell| infinities.contains(cell)), "{cx:?}");
}

#[test]
fn negative_and_oversized_scales_hold_only_rounded_multiples_or_small_fractions() {
    let rounded = || vec![numeric_typmod_col("x", false, 2, -3)];
    let x_is = |value: &str| eq(ucol("x"), numeric_lit(value));
    let not_multiple = and(
        and(neq(ucol("x"), numeric_lit("0")), gt(ucol("x"), numeric_lit("-1000"))),
        lt(ucol("x"), numeric_lit("1000")),
    );
    assert!(row_satisfying(rounded(), not_multiple).is_none());
    let too_large = and(gte(ucol("x"), numeric_lit("100000")), not_nan("x"));
    assert!(row_satisfying(rounded(), too_large).is_none());
    assert!(row_satisfying(rounded(), x_is("12500")).is_none());
    let cx = row_satisfying(rounded(), x_is("-99000")).expect("-99000");
    assert!(t_cells(&cx, "x").contains(&numeric_cell("-99000")));

    let fractions = || vec![numeric_typmod_col("x", false, 3, 5)];
    let too_large = and(gte(ucol("x"), numeric_lit("0.01")), not_nan("x"));
    assert!(row_satisfying(fractions(), too_large).is_none());
    assert!(row_satisfying(fractions(), x_is("0.000001")).is_none());
    let cx = row_satisfying(fractions(), x_is("0.00999")).expect("fits");
    assert!(t_cells(&cx, "x").contains(&numeric_cell("0.00999")));
}

#[test]
fn opposite_infinities_add_to_nan_and_nan_needs_a_nan_or_opposite_infinities() {
    let columns = vec![numeric_col("x", false), numeric_col("y", false)];
    let opposite =
        and(eq(ucol("x"), numeric_lit("Infinity")), eq(ucol("y"), numeric_lit("-Infinity")));
    let not_nan_sum = neq(add(ucol("x"), ucol("y")), numeric_lit("NaN"));
    assert!(row_satisfying(columns.clone(), and(opposite, not_nan_sum)).is_none());
    let same_infinities_minus = and(
        and(eq(ucol("x"), numeric_lit("Infinity")), eq(ucol("y"), ucol("x"))),
        neq(bin(BinaryOp::Sub, ucol("x"), ucol("y")), numeric_lit("NaN")),
    );
    assert!(row_satisfying(columns.clone(), same_infinities_minus).is_none());

    let nan_sum =
        and(eq(add(ucol("x"), ucol("y")), numeric_lit("NaN")), and(not_nan("x"), not_nan("y")));
    let cx = row_satisfying(columns, nan_sum).expect("opposite infinities sum to NaN");
    let pairs: Vec<_> = t_cells(&cx, "x").into_iter().zip(t_cells(&cx, "y")).collect();
    let opposite_pairs = [
        (numeric_cell("Infinity"), numeric_cell("-Infinity")),
        (numeric_cell("-Infinity"), numeric_cell("Infinity")),
    ];
    assert!(pairs.iter().any(|pair| opposite_pairs.contains(pair)), "{cx:?}");
}

#[test]
fn numeric_sum_is_null_over_no_values_and_nan_only_with_a_nan_or_both_infinities() {
    let sum_x = aggregate(scan("t", None), Vec::new(), vec![agg_sum(uref("x"), "total")]);
    let nullable = || vec![numeric_col("x", true)];
    let output = validate_plan(&table_catalog("t", nullable()), &sum_x).expect("SUM validates");
    assert_eq!(output.columns[0].ty, SqlType::Numeric.into());
    let cx = t(nullable(), 2)
        .find_violation(&sum_x, &not_null_law("total"))
        .expect("SUM over zero non-NULL rows is NULL");
    assert!(t_cells(&cx, "x").iter().all(CellValue::is_null), "{cx:?}");
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cx.output.rows[0].cells, vec![CellValue::Null]);

    let nan_total = marker(filter(sum_x, eq(ucol("total"), numeric_lit("NaN"))));
    let law = not_null_law("marker");
    let cx = t(nullable(), 2).find_violation(&nan_total, &law).expect("a NaN SUM is reachable");
    let xs = t_cells(&cx, "x");
    let has = |text: &str| xs.contains(&numeric_cell(text));
    assert!(has("NaN") || (has("Infinity") && has("-Infinity")), "{cx:?}");

    let typmod = t(vec![numeric_typmod_col("x", true, 10, 2)], 2);
    let cx = typmod.find_violation(&nan_total, &law).expect("NaN cell reaches SUM");
    assert!(t_cells(&cx, "x").contains(&numeric_cell("NaN")), "{cx:?}");
}

#[test]
fn numeric_arithmetic_propagates_null_and_keeps_the_numeric_type() {
    let items =
        vec![(add(ucol("x"), int_lit(1)), "total"), (unary(UnaryOp::Neg, ucol("x")), "negated")];
    let plan = project(scan("t", None), items);
    let nullable = vec![numeric_col("x", true)];
    let output = validate_plan(&table_catalog("t", nullable.clone()), &plan)
        .expect("numeric arithmetic validates");
    assert!(output.columns.iter().all(|column| column.ty.sql == SqlType::Numeric));
    let cx =
        t(nullable, 2).find_violation(&plan, &not_null_law("total")).expect("NULL + 1 is NULL");
    assert!(t_cells(&cx, "x").contains(&CellValue::Null), "{cx:?}");
    assert!(column_cells(&cx.output, "total").contains(&CellValue::Null));

    t(vec![numeric_col("x", false)], 2).proves(&plan, &not_null_law("negated"));
}

#[test]
fn bag_semantics_keep_duplicate_numerics_until_distinct() {
    let columns = || vec![numeric_typmod_col("x", false, 5, 2)];
    let projected = project_columns(scan("t", None), &["x"]);
    let law = unique_law(&["x"], true);
    let cx = t(columns(), 2).find_violation(&projected, &law).expect("duplicates");
    let xs = column_cells(&cx.output, "x");
    assert_eq!(xs.len(), 2, "{cx:?}");
    assert_eq!(xs[0], xs[1]);

    t(columns(), 3).proves(&distinct(projected), &law);
}

#[test]
fn nan_equals_nan_in_unique_axioms_distinct_group_by_and_join_keys() {
    let law = unique_law(&["x"], true);
    for (value, typmod) in [("NaN", None), ("1", Some((5, 2))), ("Infinity", None)] {
        let column = match typmod {
            Some((precision, scale)) => numeric_typmod_col("x", false, precision, scale),
            None => numeric_col("x", false),
        };
        let plan = project_columns(scan_where("t", eq(ucol("x"), numeric_lit(value))), &["x"]);
        let cx = t(vec![column.clone()], 2).find_violation(&plan, &law).expect("duplicate rows");
        assert_eq!(column_cells(&cx.output, "x"), vec![numeric_cell(value), numeric_cell(value)]);
        let keyed = t(vec![column], 3).with(vec![unique_axiom("t", &["x"], true)]);
        keyed.proves(&plan, &law);
    }

    let nan_rows = scan_where("t", eq(ucol("x"), numeric_lit("NaN")));
    let grouped = aggregate(nan_rows.clone(), vec![uref("x")], vec![agg_count_star("n")]);
    let collapsed = distinct(project_columns(nan_rows, &["x"]));
    for plan in [grouped, collapsed] {
        t(vec![numeric_col("x", true)], 3).proves(&plan, &unique_law(&["x"], false));
    }

    let self_join = join(
        JoinKind::Left,
        scan("t", Some("a")),
        scan("t", Some("b")),
        eq(qcol("a", "x"), qcol("b", "x")),
    );
    let matched = filter(self_join, is_not_null(qcol("a", "x")));
    let plan = project(matched, vec![(qcol("a", "x"), "ax"), (qcol("b", "x"), "bx")]);
    t(vec![numeric_col("x", true)], 2).proves(&plan, &not_null_law("bx"));
}

#[test]
fn foreign_keys_between_numeric_columns_match_nan_and_equal_decimals() {
    let parents = table_schema("p", vec![numeric_typmod_col("x", false, 5, 2)]);
    let children = table_schema("c", vec![numeric_col("y", true)]);
    let children_left_join_parents =
        join(JoinKind::Left, scan("c", None), scan("p", None), eq(qcol("c", "y"), qcol("p", "x")));
    let matched = filter(children_left_join_parents, is_not_null(qcol("c", "y")));
    let plan = project(matched, vec![(qcol("p", "x"), "parent")]);
    let law = not_null_law("parent");
    let unconstrained = verifier(catalog(vec![parents, children]), 2);
    unconstrained.with(vec![fk_axiom("c", "y", "p", "x")]).proves(&plan, &law);
    let cx = unconstrained.find_violation(&plan, &law).expect("no FK, no parent");
    assert!(!cx.output.rows.is_empty());
}

fn thirds_and_halves(copies: usize) -> RelationalExpression {
    let sum = (1..copies).fold(ucol("x"), |acc, _| add(acc, ucol("x")));
    project_columns(scan_where("t", eq(sum, int_lit(1))), &["y"])
}

#[test]
fn non_decimal_models_are_refined_to_postgresql_decimals() {
    let numeric = t(vec![numeric_col("x", false), null_col("y", SqlType::Int)], 2);
    let law = not_null_law("y");
    numeric.proves(&thirds_and_halves(3), &law);
    let cx = numeric.find_violation(&thirds_and_halves(2), &law).expect("x = 0.5");
    assert!(t_cells(&cx, "x").contains(&numeric_cell("0.5")), "{cx:?}");

    let typmod = t(vec![numeric_typmod_col("x", false, 10, 2), null_col("y", SqlType::Int)], 2);
    typmod.proves(&thirds_and_halves(3), &law);
}

#[test]
fn mixed_int_and_numeric_comparisons_promote_the_int_side() {
    let columns =
        || vec![not_null_col("qty", SqlType::Int), numeric_typmod_col("price", false, 5, 2)];
    let between = |upper: i64| {
        let price_above =
            and(gt(ucol("qty"), ucol("price")), gt(ucol("price"), numeric_lit("2.5")));
        and(price_above, lt(ucol("qty"), int_lit(upper)))
    };
    assert!(row_satisfying(columns(), between(3)).is_none());
    let cx = row_satisfying(columns(), between(4)).expect("qty = 3, price in (2.5, 3)");
    assert!(t_cells(&cx, "qty").contains(&CellValue::Int(3)), "{cx:?}");
}

#[test]
fn preserves_sum_compares_int_and_numeric_totals_exactly() {
    let qty = t(vec![null_col("qty", SqlType::Int)], 2);
    let shifted =
        |offset: &str| project(scan("t", None), vec![(add(ucol("qty"), numeric_lit(offset)), "q")]);
    let law = preserves_sum_law("t", "qty", "q");
    qty.proves(&shifted("0.00"), &law);
    let cx = qty.find_violation(&shifted("0.5"), &law).expect("+0.5 changes the sum");
    assert!(t_cells(&cx, "qty").iter().any(|cell| !cell.is_null()), "{cx:?}");
}

#[test]
fn grouped_numeric_sums_preserve_the_total_even_with_nan_and_infinities() {
    let columns = || vec![null_col("k", SqlType::Int), numeric_col("amount", true)];
    let grouped =
        aggregate(scan("t", None), vec![uref("k")], vec![agg_sum(uref("amount"), "total")]);
    let law = preserves_sum_law("t", "amount", "total");
    t(columns(), 3).proves(&grouped, &law);

    let positive = project(
        scan_where("t", gt(ucol("amount"), numeric_lit("0"))),
        vec![(ucol("amount"), "total")],
    );
    let cx = t(columns(), 2).find_violation(&positive, &law).expect("dropping rows changes SUM");
    assert!(!input_table(&cx, "t").rows.is_empty());
}

#[test]
fn dump_smt2_numeric_grouped_sum_preserves_sum_matches_snapshot() {
    let columns = vec![
        null_col("customer_id", SqlType::Int),
        numeric_typmod_col("amount", true, 10, 2),
        numeric_col("fee", true),
    ];
    let grouped = aggregate(
        rename(scan("orders", None), "o"),
        vec![uref("customer_id")],
        vec![agg_sum(uref("amount"), "total")],
    );
    let law = preserves_sum_law("orders", "amount", "total");
    let verification = verifier(table_catalog("orders", columns), 2).spec(&law);
    let first = law_smt2(&grouped, &verification, &law, 2).expect("dump_smt2 succeeds");
    let second = law_smt2(&grouped, &verification, &law, 2).expect("second dump succeeds");
    assert_eq!(first, second);
    assert_smt2_snapshot("numeric__grouped_sum_preserves_sum_bound2", &first);
}
