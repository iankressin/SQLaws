use sqlws_ir::{
    AggFunc, AggOp, BinaryOp, Catalog, CellValue, ClaimResult, ColumnDef, ColumnName,
    Counterexample, JoinKind, Literal, Outcome, RelationalExpression, ScalarExpression, SqlType,
    TableInstance, TableName, UnaryOp, validate_plan,
};
use sqlws_laws::Call;

use crate::support::assert::{assert_proven, assert_smt2_snapshot, law_smt2};
use crate::support::case::verified;
use crate::support::dsl::{
    agg_item, bin, bound, catalog, fk_axiom, int_lit, not_null_col, not_null_law, null_col,
    numeric_cell, numeric_col, numeric_lit, numeric_typmod_col, preserves_sum_law, proj_item, qcol,
    rename, scan, spec, table_schema, ucol, unary, unique_axiom, unique_law, uref,
};

fn t_catalog(columns: Vec<ColumnDef>) -> Catalog {
    catalog(vec![table_schema("t", columns)])
}

fn filter_t(predicate: ScalarExpression) -> RelationalExpression {
    RelationalExpression::Filter { input: Box::new(scan("t", None)), predicate }
}

fn project(
    input: RelationalExpression,
    items: Vec<(ScalarExpression, &str)>,
) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(input),
        items: items.into_iter().map(|(expr, alias)| proj_item(expr, alias)).collect(),
    }
}

fn and(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    bin(BinaryOp::And, left, right)
}

fn eq(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    bin(BinaryOp::Eq, left, right)
}

fn neq(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    bin(BinaryOp::Neq, left, right)
}

fn add(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    bin(BinaryOp::Add, left, right)
}

fn not_nan(column: &str) -> ScalarExpression {
    neq(ucol(column), numeric_lit("NaN"))
}

fn outcome(
    plan: &RelationalExpression,
    columns: Catalog,
    axioms: Vec<Call>,
    law: &Call,
    max_bound: usize,
) -> Option<Counterexample> {
    let verification = spec(columns, axioms, vec![law.clone()], max_bound);
    let pairs = verified(plan, &verification);
    let [(call, result)] =
        <[(Call, ClaimResult); 1]>::try_from(pairs).expect("one law, one result");
    assert_eq!(&call, law);
    match result.outcome {
        Outcome::Violated { counterexample, witness: _ } => Some(counterexample),
        Outcome::Proven { bound: proven, uses: _ } => {
            assert_eq!(proven, bound(max_bound));
            None
        }
    }
}

fn row_satisfying(
    columns: Vec<ColumnDef>,
    axioms: Vec<Call>,
    predicate: ScalarExpression,
) -> Option<Counterexample> {
    let marker = ScalarExpression::Literal(Literal::TypedNull(SqlType::Int));
    let plan = project(filter_t(predicate), vec![(marker, "marker")]);
    outcome(&plan, t_catalog(columns), axioms, &not_null_law("marker"), 2)
}

fn t_rows(cx: &Counterexample) -> &TableInstance {
    &cx.inputs[&TableName::public("t")]
}

fn cells_of(table: &TableInstance, column: &str) -> Vec<CellValue> {
    let idx = table.column_index(&ColumnName::new(column)).expect("column exists");
    table.rows.iter().map(|row| row.cells[idx].clone()).collect()
}

#[test]
fn nan_is_stored_in_typmod_columns_and_sorts_above_every_finite_value() {
    for (precision, scale, limit) in [(5, 0, "99999"), (10, 2, "99999999.99")] {
        let columns = vec![numeric_typmod_col("x", false, precision, scale)];
        let above_limit = bin(BinaryOp::Gt, ucol("x"), numeric_lit(limit));
        let cx = row_satisfying(columns.clone(), Vec::new(), above_limit)
            .expect("NaN exceeds the limit");
        assert!(cells_of(t_rows(&cx), "x").contains(&numeric_cell("NaN")), "{cx:?}");
        let finite_above = and(bin(BinaryOp::Gt, ucol("x"), numeric_lit(limit)), not_nan("x"));
        assert!(row_satisfying(columns, Vec::new(), finite_above).is_none());
    }
}

#[test]
fn infinities_are_rejected_by_typmod_columns_but_stored_in_unconstrained_numeric() {
    let infinite = bin(
        BinaryOp::Or,
        eq(ucol("x"), numeric_lit("Infinity")),
        eq(ucol("x"), numeric_lit("-Infinity")),
    );
    let typmod = vec![numeric_typmod_col("x", false, 5, 0)];
    assert!(row_satisfying(typmod, Vec::new(), infinite.clone()).is_none());
    let cx = row_satisfying(vec![numeric_col("x", false)], Vec::new(), infinite)
        .expect("unconstrained numeric stores infinities");
    let infinities = [numeric_cell("Infinity"), numeric_cell("-Infinity")];
    assert!(cells_of(t_rows(&cx), "x").iter().any(|cell| infinities.contains(cell)), "{cx:?}");
}

#[test]
fn opposite_infinities_add_to_nan_and_nan_needs_a_nan_or_opposite_infinities() {
    let columns = vec![numeric_col("x", false), numeric_col("y", false)];
    let opposite =
        and(eq(ucol("x"), numeric_lit("Infinity")), eq(ucol("y"), numeric_lit("-Infinity")));
    let not_nan_sum = neq(add(ucol("x"), ucol("y")), numeric_lit("NaN"));
    assert!(row_satisfying(columns.clone(), Vec::new(), and(opposite, not_nan_sum)).is_none());
    let same_infinities_minus = and(
        and(eq(ucol("x"), numeric_lit("Infinity")), eq(ucol("y"), ucol("x"))),
        neq(bin(BinaryOp::Sub, ucol("x"), ucol("y")), numeric_lit("NaN")),
    );
    assert!(row_satisfying(columns.clone(), Vec::new(), same_infinities_minus).is_none());

    let nan_sum =
        and(eq(add(ucol("x"), ucol("y")), numeric_lit("NaN")), and(not_nan("x"), not_nan("y")));
    let cx = row_satisfying(columns, Vec::new(), nan_sum).expect("opposite infinities sum to NaN");
    let rows = t_rows(&cx);
    let pairs: Vec<_> = cells_of(rows, "x").into_iter().zip(cells_of(rows, "y")).collect();
    let opposite_pairs = [
        (numeric_cell("Infinity"), numeric_cell("-Infinity")),
        (numeric_cell("-Infinity"), numeric_cell("Infinity")),
    ];
    assert!(pairs.iter().any(|pair| opposite_pairs.contains(pair)), "{cx:?}");
}

fn sum_t(input_column: &str) -> RelationalExpression {
    RelationalExpression::Aggregate {
        input: Box::new(scan("t", None)),
        group_by: Vec::new(),
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref(input_column)), "total")],
    }
}

#[test]
fn sum_over_numeric_is_null_over_zero_non_null_rows() {
    let columns = t_catalog(vec![numeric_col("x", true)]);
    let output = validate_plan(&columns, &sum_t("x")).expect("SUM(numeric) validates");
    assert_eq!(output.columns[0].ty, SqlType::Numeric.into());
    let cx = outcome(&sum_t("x"), columns, Vec::new(), &not_null_law("total"), 2)
        .expect("SUM over zero non-NULL rows is NULL");
    assert!(cells_of(t_rows(&cx), "x").iter().all(CellValue::is_null), "{cx:?}");
    assert_eq!(cx.output.rows.len(), 1);
    assert_eq!(cx.output.rows[0].cells, vec![CellValue::Null]);
}

#[test]
fn sum_is_nan_only_with_a_nan_input_or_both_infinities() {
    let nan_total = RelationalExpression::Filter {
        input: Box::new(sum_t("x")),
        predicate: eq(ucol("total"), numeric_lit("NaN")),
    };
    let plan = project(
        nan_total,
        vec![(ScalarExpression::Literal(Literal::TypedNull(SqlType::Int)), "marker")],
    );
    let law = not_null_law("marker");
    let cx = outcome(&plan, t_catalog(vec![numeric_col("x", true)]), Vec::new(), &law, 2)
        .expect("a NaN SUM is reachable");
    let xs = cells_of(t_rows(&cx), "x");
    let has = |text: &str| xs.contains(&numeric_cell(text));
    assert!(has("NaN") || (has("Infinity") && has("-Infinity")), "{cx:?}");

    let typmod = t_catalog(vec![numeric_typmod_col("x", true, 10, 2)]);
    let cx = outcome(&plan, typmod, Vec::new(), &law, 2).expect("NaN cell reaches SUM");
    assert!(cells_of(t_rows(&cx), "x").contains(&numeric_cell("NaN")), "{cx:?}");
}

#[test]
fn numeric_arithmetic_propagates_null_and_keeps_the_numeric_type() {
    let plan = project(
        scan("t", None),
        vec![(add(ucol("x"), int_lit(1)), "total"), (unary(UnaryOp::Neg, ucol("x")), "negated")],
    );
    let nullable = t_catalog(vec![numeric_col("x", true)]);
    let output = validate_plan(&nullable, &plan).expect("numeric arithmetic validates");
    assert!(output.columns.iter().all(|column| column.ty.sql == SqlType::Numeric));
    let cx =
        outcome(&plan, nullable, Vec::new(), &not_null_law("total"), 2).expect("NULL + 1 is NULL");
    assert!(cells_of(t_rows(&cx), "x").contains(&CellValue::Null), "{cx:?}");
    assert!(cells_of(&cx.output, "total").contains(&CellValue::Null));

    let required = t_catalog(vec![numeric_col("x", false)]);
    let law = not_null_law("negated");
    assert_proven(&plan, &spec(required, Vec::new(), vec![law.clone()], 2), &law, 2);
}

#[test]
fn bag_semantics_keep_duplicate_numerics_until_distinct() {
    let columns = t_catalog(vec![numeric_typmod_col("x", false, 5, 2)]);
    let projected = project(scan("t", None), vec![(ucol("x"), "x")]);
    let law = unique_law(&["x"], true);
    let cx = outcome(&projected, columns.clone(), Vec::new(), &law, 2).expect("duplicates");
    let xs = cells_of(&cx.output, "x");
    assert_eq!(xs.len(), 2, "{cx:?}");
    assert_eq!(xs[0], xs[1]);

    let distinct = RelationalExpression::Distinct { input: Box::new(projected) };
    assert_proven(&distinct, &spec(columns, Vec::new(), vec![law.clone()], 3), &law, 3);
}

#[test]
fn unique_axioms_compare_numerics_by_value_so_nan_equals_nan() {
    let law = unique_law(&["x"], true);
    for (value, typmod) in [("NaN", None), ("1", Some((5, 2))), ("Infinity", None)] {
        let column = match typmod {
            Some((precision, scale)) => numeric_typmod_col("x", false, precision, scale),
            None => numeric_col("x", false),
        };
        let columns = t_catalog(vec![column]);
        let plan = project(filter_t(eq(ucol("x"), numeric_lit(value))), vec![(ucol("x"), "x")]);
        let cx = outcome(&plan, columns.clone(), Vec::new(), &law, 2).expect("duplicate rows");
        assert_eq!(cells_of(&cx.output, "x"), vec![numeric_cell(value), numeric_cell(value)]);
        let axiom = unique_axiom("t", &["x"], true);
        assert_proven(&plan, &spec(columns, vec![axiom], vec![law.clone()], 3), &law, 3);
    }
}

#[test]
fn distinct_and_group_by_collapse_nan_rows_into_one_key() {
    let columns = t_catalog(vec![numeric_col("x", true)]);
    let nan_rows = filter_t(eq(ucol("x"), numeric_lit("NaN")));
    let grouped = RelationalExpression::Aggregate {
        input: Box::new(nan_rows.clone()),
        group_by: vec![uref("x")],
        aggregates: vec![agg_item(AggOp::count_star(), "n")],
    };
    let distinct = RelationalExpression::Distinct {
        input: Box::new(project(nan_rows, vec![(ucol("x"), "x")])),
    };
    let law = unique_law(&["x"], false);
    for plan in [grouped, distinct] {
        assert_proven(&plan, &spec(columns.clone(), Vec::new(), vec![law.clone()], 3), &law, 3);
    }
}

#[test]
fn left_join_on_numeric_equality_matches_nan_with_nan() {
    let join = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("t", Some("a"))),
        right: Box::new(scan("t", Some("b"))),
        on: eq(qcol("a", "x"), qcol("b", "x")),
    };
    let matched = RelationalExpression::Filter {
        input: Box::new(join),
        predicate: unary(UnaryOp::IsNotNull, qcol("a", "x")),
    };
    let plan = project(matched, vec![(qcol("a", "x"), "ax"), (qcol("b", "x"), "bx")]);
    let law = not_null_law("bx");
    let columns = t_catalog(vec![numeric_col("x", true)]);
    assert_proven(&plan, &spec(columns, Vec::new(), vec![law.clone()], 2), &law, 2);
}

#[test]
fn foreign_keys_between_numeric_columns_match_nan_and_equal_decimals() {
    let parents = table_schema("p", vec![numeric_typmod_col("x", false, 5, 2)]);
    let children = table_schema("c", vec![numeric_col("y", true)]);
    let join = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("c", None)),
        right: Box::new(scan("p", None)),
        on: eq(qcol("c", "y"), qcol("p", "x")),
    };
    let matched = RelationalExpression::Filter {
        input: Box::new(join),
        predicate: unary(UnaryOp::IsNotNull, qcol("c", "y")),
    };
    let plan = project(matched, vec![(qcol("p", "x"), "parent")]);
    let law = not_null_law("parent");
    let axioms = vec![fk_axiom("c", "y", "p", "x")];
    let columns = catalog(vec![parents, children]);
    assert_proven(&plan, &spec(columns.clone(), axioms, vec![law.clone()], 2), &law, 2);
    let cx = outcome(&plan, columns, Vec::new(), &law, 2).expect("no FK, no parent");
    assert!(!cx.output.rows.is_empty());
}

#[test]
fn negative_scale_columns_hold_only_rounded_multiples() {
    let columns = || vec![numeric_typmod_col("x", false, 2, -3)];
    let lt = |value: &str| bin(BinaryOp::Lt, ucol("x"), numeric_lit(value));
    let gt = |value: &str| bin(BinaryOp::Gt, ucol("x"), numeric_lit(value));
    let not_multiple = and(and(neq(ucol("x"), numeric_lit("0")), gt("-1000")), lt("1000"));
    assert!(row_satisfying(columns(), Vec::new(), not_multiple).is_none());
    let too_large = and(bin(BinaryOp::Gte, ucol("x"), numeric_lit("100000")), not_nan("x"));
    assert!(row_satisfying(columns(), Vec::new(), too_large).is_none());
    assert!(row_satisfying(columns(), Vec::new(), eq(ucol("x"), numeric_lit("12500"))).is_none());
    let cx = row_satisfying(columns(), Vec::new(), eq(ucol("x"), numeric_lit("-99000")))
        .expect("-99000");
    assert!(cells_of(t_rows(&cx), "x").contains(&numeric_cell("-99000")));
}

#[test]
fn scale_above_precision_columns_hold_only_small_fractions() {
    let columns = || vec![numeric_typmod_col("x", false, 3, 5)];
    let too_large = and(bin(BinaryOp::Gte, ucol("x"), numeric_lit("0.01")), not_nan("x"));
    assert!(row_satisfying(columns(), Vec::new(), too_large).is_none());
    assert!(
        row_satisfying(columns(), Vec::new(), eq(ucol("x"), numeric_lit("0.000001"))).is_none()
    );
    let cx =
        row_satisfying(columns(), Vec::new(), eq(ucol("x"), numeric_lit("0.00999"))).expect("fits");
    assert!(cells_of(t_rows(&cx), "x").contains(&numeric_cell("0.00999")));
}

fn thirds_and_halves(copies: usize) -> RelationalExpression {
    let sum = (1..copies).fold(ucol("x"), |acc, _| add(acc, ucol("x")));
    project(filter_t(eq(sum, int_lit(1))), vec![(ucol("y"), "y")])
}

#[test]
fn non_decimal_models_are_refined_to_postgresql_decimals() {
    let columns = || t_catalog(vec![numeric_col("x", false), null_col("y", SqlType::Int)]);
    let law = not_null_law("y");
    assert_proven(
        &thirds_and_halves(3),
        &spec(columns(), Vec::new(), vec![law.clone()], 2),
        &law,
        2,
    );
    let cx = outcome(&thirds_and_halves(2), columns(), Vec::new(), &law, 2).expect("x = 0.5");
    assert!(cells_of(t_rows(&cx), "x").contains(&numeric_cell("0.5")), "{cx:?}");

    let typmod =
        t_catalog(vec![numeric_typmod_col("x", false, 10, 2), null_col("y", SqlType::Int)]);
    assert_proven(&thirds_and_halves(3), &spec(typmod, Vec::new(), vec![law.clone()], 2), &law, 2);
}

#[test]
fn mixed_int_and_numeric_comparisons_promote_the_int_side() {
    let columns =
        || vec![not_null_col("qty", SqlType::Int), numeric_typmod_col("price", false, 5, 2)];
    let between = |upper: i64| {
        and(
            and(
                bin(BinaryOp::Gt, ucol("qty"), ucol("price")),
                bin(BinaryOp::Gt, ucol("price"), numeric_lit("2.5")),
            ),
            bin(BinaryOp::Lt, ucol("qty"), int_lit(upper)),
        )
    };
    assert!(row_satisfying(columns(), Vec::new(), between(3)).is_none());
    let cx = row_satisfying(columns(), Vec::new(), between(4)).expect("qty = 3, price in (2.5, 3)");
    assert!(cells_of(t_rows(&cx), "qty").contains(&CellValue::Int(3)), "{cx:?}");
}

#[test]
fn preserves_sum_compares_int_and_numeric_totals_exactly() {
    let columns = || t_catalog(vec![null_col("qty", SqlType::Int)]);
    let shifted =
        |offset: &str| project(scan("t", None), vec![(add(ucol("qty"), numeric_lit(offset)), "q")]);
    let law = preserves_sum_law("t", "qty", "q");
    assert_proven(&shifted("0.00"), &spec(columns(), Vec::new(), vec![law.clone()], 2), &law, 2);
    let cx =
        outcome(&shifted("0.5"), columns(), Vec::new(), &law, 2).expect("+0.5 changes the sum");
    assert!(cells_of(t_rows(&cx), "qty").iter().any(|cell| !cell.is_null()), "{cx:?}");
}

#[test]
fn grouped_numeric_sums_preserve_the_total_even_with_nan_and_infinities() {
    let columns = t_catalog(vec![null_col("k", SqlType::Int), numeric_col("amount", true)]);
    let grouped = RelationalExpression::Aggregate {
        input: Box::new(scan("t", None)),
        group_by: vec![uref("k")],
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("amount")), "total")],
    };
    let law = preserves_sum_law("t", "amount", "total");
    assert_proven(&grouped, &spec(columns.clone(), Vec::new(), vec![law.clone()], 3), &law, 3);

    let positive = project(
        RelationalExpression::Filter {
            input: Box::new(scan("t", None)),
            predicate: bin(BinaryOp::Gt, ucol("amount"), numeric_lit("0")),
        },
        vec![(ucol("amount"), "total")],
    );
    let cx = outcome(&positive, columns, Vec::new(), &law, 2).expect("dropping rows changes SUM");
    assert!(!t_rows(&cx).rows.is_empty());
}

#[test]
fn dump_smt2_numeric_grouped_sum_preserves_sum_matches_snapshot() {
    let columns = catalog(vec![table_schema(
        "orders",
        vec![
            null_col("customer_id", SqlType::Int),
            numeric_typmod_col("amount", true, 10, 2),
            numeric_col("fee", true),
        ],
    )]);
    let grouped = RelationalExpression::Aggregate {
        input: Box::new(rename(scan("orders", None), "o")),
        group_by: vec![uref("customer_id")],
        aggregates: vec![agg_item(AggOp::of(AggFunc::Sum, uref("amount")), "total")],
    };
    let law = preserves_sum_law("orders", "amount", "total");
    let verification = spec(columns, Vec::new(), vec![law.clone()], 2);
    let first = law_smt2(&grouped, &verification, &law, 2).expect("dump_smt2 succeeds");
    let second = law_smt2(&grouped, &verification, &law, 2).expect("second dump succeeds");
    assert_eq!(first, second);
    assert_smt2_snapshot("numeric__grouped_sum_preserves_sum_bound2", &first);
}
