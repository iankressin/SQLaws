use sqlws_frontend::{
    FrontendError, JoinSide, JoinUsingError, LoweredQuery, SessionSettings, TextSpan,
    parse_and_lower_sql, parse_schema_toml,
};
use sqlws_ir::{
    ColumnName, ColumnRef, IrError, OutputColumn, RelationName, SqlType, TableQualifier,
    TypeContext,
};

const JOIN_SCHEMA_TOML: &str = r#"
[[tables]]
name = "a"
columns = [
  { name = "x", type = "int", nullable = false },
  { name = "y", type = "int", nullable = true },
  { name = "z", type = "text", nullable = false },
  { name = "a_only", type = "text", nullable = false },
]

[[tables]]
name = "b"
columns = [
  { name = "x", type = "int", nullable = true },
  { name = "y", type = "int", nullable = false },
  { name = "b_only", type = "int", nullable = false },
]

[[tables]]
name = "c"
columns = [
  { name = "y", type = "int", nullable = false },
  { name = "z", type = "text", nullable = false },
  { name = "c_only", type = "bool", nullable = false },
]

[[tables]]
name = "d"
columns = [
  { name = "x", type = "int", nullable = true },
  { name = "d_only", type = "int", nullable = false },
]

[[tables]]
name = "k"
columns = [
  { name = "x", type = "int", nullable = false },
  { name = "y", type = "int", nullable = false },
  { name = "z", type = "text", nullable = false },
  { name = "k_only", type = "bool", nullable = false },
]

[[tables]]
name = "t1"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "t1_only", type = "text", nullable = false },
]

[[tables]]
name = "t2"
columns = [
  { name = "a_id", type = "int", nullable = false },
  { name = "val", type = "int", nullable = false },
]

[[tables]]
name = "t3"
columns = [
  { name = "val", type = "int", nullable = false },
  { name = "t3_only", type = "bool", nullable = false },
]

[[tables]]
name = "orders"
columns = [
  { name = "order_id", type = "int", nullable = false },
  { name = "customer_id", type = "int", nullable = true },
  { name = "amount", type = "int", nullable = false },
]
"#;

const CASED_SCHEMA_TOML: &str = r#"
[[tables]]
name = "left_items"
columns = [
  { name = "Id", type = "int", nullable = false },
  { name = "left_val", type = "text", nullable = false },
]

[[tables]]
name = "right_items"
columns = [
  { name = "Id", type = "int", nullable = false },
  { name = "right_val", type = "int", nullable = false },
]
"#;

const TEMPORAL_SCHEMA_TOML: &str = r#"
[[tables]]
name = "ta"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "event_day", type = "date", nullable = false },
  { name = "ts", type = "timestamp", nullable = false },
]

[[tables]]
name = "tb"
columns = [
  { name = "event_day", type = "date", nullable = true },
  { name = "label", type = "text", nullable = false },
]

[[tables]]
name = "mismatch_text"
columns = [
  { name = "id", type = "text", nullable = false },
  { name = "note", type = "text", nullable = true },
]

[[tables]]
name = "mismatch_ts"
columns = [
  { name = "event_day", type = "timestamp", nullable = false },
  { name = "extra", type = "int", nullable = true },
]
"#;

fn lower_with(schema_toml: &str, sql: &str) -> Result<LoweredQuery, FrontendError> {
    let schema = parse_schema_toml(schema_toml).expect("schema should parse");
    let session: &SessionSettings = schema.session();
    parse_and_lower_sql(sql, schema.catalog(), session)
}

fn lower_ok(sql: &str) -> LoweredQuery {
    lower_with(JOIN_SCHEMA_TOML, sql)
        .unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"))
}

fn lower_err(sql: &str) -> FrontendError {
    lower_with(JOIN_SCHEMA_TOML, sql).expect_err("query should fail lowering")
}

fn lower_ok_with(schema_toml: &str, sql: &str) -> LoweredQuery {
    lower_with(schema_toml, sql).unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"))
}

fn lower_err_with(schema_toml: &str, sql: &str) -> FrontendError {
    lower_with(schema_toml, sql).expect_err("query should fail lowering")
}

fn schema_summary(columns: &[OutputColumn]) -> Vec<(&str, SqlType, bool)> {
    columns.iter().map(|col| (col.name.as_str(), col.ty, col.nullable)).collect()
}

fn assert_span_in_bounds(sql: &str, span: TextSpan) {
    let end = span.offset + span.len;
    assert!(end <= sql.len(), "span {span:?} exceeds sql len {}", sql.len());
    assert!(sql.is_char_boundary(span.offset), "span offset {span:?} not on char boundary");
    assert!(sql.is_char_boundary(end), "span end {span:?} not on char boundary");
}

fn require_span(sql: &str, err: &FrontendError) -> TextSpan {
    let span = err.span().unwrap_or_else(|| panic!("expected span for `{sql}`, got {err:?}"));
    assert!(span.len > 0, "expected non-empty span for `{sql}`");
    assert_span_in_bounds(sql, span);
    span
}

fn span_text<'s>(sql: &'s str, err: &FrontendError) -> &'s str {
    let span = require_span(sql, err);
    &sql[span.offset..span.offset + span.len]
}

fn assert_join_using_err(
    schema_toml: &str,
    sql: &str,
    expected_source: &JoinUsingError,
    expected_message: &str,
) -> TextSpan {
    let err = lower_err_with(schema_toml, sql);
    let FrontendError::InvalidJoinUsing { source, .. } = &err else {
        panic!("expected InvalidJoinUsing for `{sql}`, got {err:?}");
    };
    assert_eq!(source, expected_source, "`{sql}`");
    assert_eq!(source.to_string(), expected_message, "`{sql}`");
    assert_eq!(err.to_string(), expected_message, "`{sql}`");
    require_span(sql, &err)
}

fn assert_ir_err(schema_toml: &str, sql: &str, expected: &IrError) -> TextSpan {
    let err = lower_err_with(schema_toml, sql);
    let FrontendError::Ir { source, .. } = &err else {
        panic!("expected Ir error for `{sql}`, got {err:?}");
    };
    assert_eq!(source, expected, "`{sql}`");
    require_span(sql, &err)
}

#[test]
fn basic_single_column_inner_and_bare_join_using() {
    let expected_plan = [
        "Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.d.d_only AS d_only]",
        "  Join [INNER ON public.a.x = public.d.x]",
        "    Scan public.a",
        "    Scan public.d",
    ]
    .join("\n");
    let expected_schema = vec![
        ("x", SqlType::Int, false),
        ("y", SqlType::Int, true),
        ("z", SqlType::Text, false),
        ("a_only", SqlType::Text, false),
        ("d_only", SqlType::Int, false),
    ];

    for sql in ["SELECT * FROM a INNER JOIN d USING (x)", "SELECT * FROM a JOIN d USING (x)"] {
        let lowered = lower_ok(sql);
        assert_eq!(format!("{}", lowered.plan), expected_plan, "`{sql}`");
        assert_eq!(schema_summary(&lowered.output_schema.columns), expected_schema, "`{sql}`");
    }

    let unmerged = lower_ok("SELECT x, a_only, d_only FROM a INNER JOIN d USING (x)");
    let expected_unmerged = [
        "Project [public.a.x AS x, a_only AS a_only, d_only AS d_only]",
        "  Join [INNER ON public.a.x = public.d.x]",
        "    Scan public.a",
        "    Scan public.d",
    ]
    .join("\n");
    assert_eq!(format!("{}", unmerged.plan), expected_unmerged);
}

#[test]
fn basic_single_column_left_and_left_outer_join_using() {
    let expected_plan = [
        "Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.d.d_only AS d_only]",
        "  Join [LEFT ON public.a.x = public.d.x]",
        "    Scan public.a",
        "    Scan public.d",
    ]
    .join("\n");
    let expected_schema = vec![
        ("x", SqlType::Int, false),
        ("y", SqlType::Int, true),
        ("z", SqlType::Text, false),
        ("a_only", SqlType::Text, false),
        ("d_only", SqlType::Int, true),
    ];

    for sql in
        ["SELECT * FROM a LEFT JOIN d USING (x)", "SELECT * FROM a LEFT OUTER JOIN d USING (x)"]
    {
        let lowered = lower_ok(sql);
        assert_eq!(format!("{}", lowered.plan), expected_plan, "`{sql}`");
        assert_eq!(schema_summary(&lowered.output_schema.columns), expected_schema, "`{sql}`");
    }
}

#[test]
fn multi_column_using_preserves_using_order_and_left_nullability() {
    let xy_inner = lower_ok("SELECT * FROM a INNER JOIN b USING (x, y)");
    assert_eq!(
        format!("{}", xy_inner.plan),
        [
            "Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.b.b_only AS b_only]",
            "  Join [INNER ON (public.a.x = public.b.x) AND (public.a.y = public.b.y)]",
            "    Scan public.a",
            "    Scan public.b",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&xy_inner.output_schema.columns),
        vec![
            ("x", SqlType::Int, false),
            ("y", SqlType::Int, true),
            ("z", SqlType::Text, false),
            ("a_only", SqlType::Text, false),
            ("b_only", SqlType::Int, false),
        ]
    );

    let yx_left = lower_ok("SELECT * FROM a LEFT JOIN b USING (y, x)");
    assert_eq!(
        format!("{}", yx_left.plan),
        [
            "Project [public.a.y AS y, public.a.x AS x, public.a.z AS z, public.a.a_only AS a_only, public.b.b_only AS b_only]",
            "  Join [LEFT ON (public.a.y = public.b.y) AND (public.a.x = public.b.x)]",
            "    Scan public.a",
            "    Scan public.b",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&yx_left.output_schema.columns),
        vec![
            ("y", SqlType::Int, true),
            ("x", SqlType::Int, false),
            ("z", SqlType::Text, false),
            ("a_only", SqlType::Text, false),
            ("b_only", SqlType::Int, true),
        ]
    );
}

#[test]
fn three_column_using_left_associates_on_conjunction() {
    let lowered = lower_ok("SELECT * FROM a INNER JOIN k USING (x, y, z)");
    assert_eq!(
        format!("{}", lowered.plan),
        [
            "Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.k.k_only AS k_only]",
            "  Join [INNER ON ((public.a.x = public.k.x) AND (public.a.y = public.k.y)) AND (public.a.z = public.k.z)]",
            "    Scan public.a",
            "    Scan public.k",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("x", SqlType::Int, false),
            ("y", SqlType::Int, true),
            ("z", SqlType::Text, false),
            ("a_only", SqlType::Text, false),
            ("k_only", SqlType::Bool, false),
        ]
    );
}

#[test]
fn qualified_and_unqualified_refs_and_anti_join_filters() {
    let cols = lower_ok("SELECT x, a.x AS ax, b.x AS bx FROM a LEFT JOIN b USING (x)");
    assert_eq!(
        format!("{}", cols.plan),
        [
            "Project [public.a.x AS x, a.x AS ax, b.x AS bx]",
            "  Join [LEFT ON public.a.x = public.b.x]",
            "    Scan public.a",
            "    Scan public.b",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&cols.output_schema.columns),
        vec![("x", SqlType::Int, false), ("ax", SqlType::Int, false), ("bx", SqlType::Int, true),]
    );

    let anti_join = lower_ok("SELECT x, a.a_only FROM a LEFT JOIN b USING (x) WHERE b.x IS NULL");
    assert_eq!(
        format!("{}", anti_join.plan),
        [
            "Project [public.a.x AS x, a.a_only AS a_only]",
            "  Filter [b.x IS NULL]",
            "    Join [LEFT ON public.a.x = public.b.x]",
            "      Scan public.a",
            "      Scan public.b",
        ]
        .join("\n")
    );

    let left_null = lower_ok("SELECT x, a.a_only FROM a LEFT JOIN b USING (x) WHERE x IS NULL");
    assert_eq!(
        format!("{}", left_null.plan),
        [
            "Project [public.a.x AS x, a.a_only AS a_only]",
            "  Filter [public.a.x IS NULL]",
            "    Join [LEFT ON public.a.x = public.b.x]",
            "      Scan public.a",
            "      Scan public.b",
        ]
        .join("\n")
    );
}

#[test]
fn table_qualified_wildcards_expand_original_schema_order() {
    let left_star = lower_ok("SELECT a.* FROM a LEFT JOIN b USING (x)");
    assert_eq!(
        format!("{}", left_star.plan),
        [
            "Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only]",
            "  Join [LEFT ON public.a.x = public.b.x]",
            "    Scan public.a",
            "    Scan public.b",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&left_star.output_schema.columns),
        vec![
            ("x", SqlType::Int, false),
            ("y", SqlType::Int, true),
            ("z", SqlType::Text, false),
            ("a_only", SqlType::Text, false),
        ]
    );

    let right_star = lower_ok("SELECT b.* FROM a LEFT JOIN b USING (x)");
    assert_eq!(
        format!("{}", right_star.plan),
        [
            "Project [public.b.x AS x, public.b.y AS y, public.b.b_only AS b_only]",
            "  Join [LEFT ON public.a.x = public.b.x]",
            "    Scan public.a",
            "    Scan public.b",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&right_star.output_schema.columns),
        vec![("x", SqlType::Int, true), ("y", SqlType::Int, true), ("b_only", SqlType::Int, true),]
    );
}

#[test]
fn chained_using_same_column_binds_to_leftmost_merged_column() {
    let lowered = lower_ok(
        "SELECT x, a.a_only, b.b_only, k.k_only \
         FROM a LEFT JOIN b USING (x) INNER JOIN k USING (x)",
    );
    assert_eq!(
        format!("{}", lowered.plan),
        [
            "Project [public.a.x AS x, a.a_only AS a_only, b.b_only AS b_only, k.k_only AS k_only]",
            "  Join [INNER ON public.a.x = public.k.x]",
            "    Join [LEFT ON public.a.x = public.b.x]",
            "      Scan public.a",
            "      Scan public.b",
            "    Scan public.k",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("x", SqlType::Int, false),
            ("a_only", SqlType::Text, false),
            ("b_only", SqlType::Int, true),
            ("k_only", SqlType::Bool, false),
        ]
    );
}

#[test]
fn chained_using_different_columns_orders_star_recursively() {
    let lowered = lower_ok("SELECT * FROM a JOIN d USING (x) JOIN c USING (y, z)");
    assert_eq!(
        format!("{}", lowered.plan),
        [
            "Project [public.a.y AS y, public.a.z AS z, public.a.x AS x, public.a.a_only AS a_only, public.d.d_only AS d_only, public.c.c_only AS c_only]",
            "  Join [INNER ON (public.a.y = public.c.y) AND (public.a.z = public.c.z)]",
            "    Join [INNER ON public.a.x = public.d.x]",
            "      Scan public.a",
            "      Scan public.d",
            "    Scan public.c",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("y", SqlType::Int, true),
            ("z", SqlType::Text, false),
            ("x", SqlType::Int, false),
            ("a_only", SqlType::Text, false),
            ("d_only", SqlType::Int, false),
            ("c_only", SqlType::Bool, false),
        ]
    );
}

#[test]
fn mixed_on_then_using_resolves_column_from_right_side_of_earlier_join() {
    let lowered =
        lower_ok("SELECT * FROM t1 LEFT JOIN t2 ON t1.id = t2.a_id LEFT JOIN t3 USING (val)");
    assert_eq!(
        format!("{}", lowered.plan),
        [
            "Project [public.t2.val AS val, public.t1.id AS id, public.t1.t1_only AS t1_only, public.t2.a_id AS a_id, public.t3.t3_only AS t3_only]",
            "  Join [LEFT ON public.t2.val = public.t3.val]",
            "    Join [LEFT ON t1.id = t2.a_id]",
            "      Scan public.t1",
            "      Scan public.t2",
            "    Scan public.t3",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("val", SqlType::Int, true),
            ("id", SqlType::Int, false),
            ("t1_only", SqlType::Text, false),
            ("a_id", SqlType::Int, true),
            ("t3_only", SqlType::Bool, true),
        ]
    );
}

#[test]
fn using_then_on_resolves_when_unique_and_rejects_when_ambiguous() {
    let resolved = lower_ok("SELECT a.x, c.c_only FROM a JOIN d USING (x) INNER JOIN c ON x = c.y");
    assert_eq!(
        format!("{}", resolved.plan),
        [
            "Project [a.x AS x, c.c_only AS c_only]",
            "  Join [INNER ON public.a.x = c.y]",
            "    Join [INNER ON public.a.x = public.d.x]",
            "      Scan public.a",
            "      Scan public.d",
            "    Scan public.c",
        ]
        .join("\n")
    );

    let ambig_on = "SELECT a.x, k.k_only FROM a JOIN d USING (x) INNER JOIN k ON x = k.x";
    assert_ir_err(JOIN_SCHEMA_TOML, ambig_on, &IrError::AmbiguousColumn(ColumnName::new("x")));

    let ambig_select = "SELECT x FROM a JOIN d USING (x) INNER JOIN k ON a.x = k.x";
    assert_ir_err(JOIN_SCHEMA_TOML, ambig_select, &IrError::AmbiguousColumn(ColumnName::new("x")));
}

#[test]
fn using_alias_exposes_merged_columns_without_duplicating_star() {
    let refs =
        lower_ok("SELECT j.x AS jx, a.x AS ax, b.x AS bx, x FROM a LEFT JOIN b USING (x) AS j");
    assert_eq!(
        format!("{}", refs.plan),
        [
            "Project [public.a.x AS jx, a.x AS ax, b.x AS bx, public.a.x AS x]",
            "  Join [LEFT ON public.a.x = public.b.x]",
            "    Scan public.a",
            "    Scan public.b",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&refs.output_schema.columns),
        vec![
            ("jx", SqlType::Int, false),
            ("ax", SqlType::Int, false),
            ("bx", SqlType::Int, true),
            ("x", SqlType::Int, false),
        ]
    );

    let alias_star = lower_ok("SELECT j.* FROM a INNER JOIN b USING (y, x) AS j");
    assert_eq!(
        format!("{}", alias_star.plan),
        [
            "Project [public.a.y AS y, public.a.x AS x]",
            "  Join [INNER ON (public.a.y = public.b.y) AND (public.a.x = public.b.x)]",
            "    Scan public.a",
            "    Scan public.b",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&alias_star.output_schema.columns),
        vec![("y", SqlType::Int, true), ("x", SqlType::Int, false)]
    );

    let full_star = lower_ok("SELECT * FROM a INNER JOIN b USING (x, y) AS j");
    assert_eq!(
        format!("{}", full_star.plan),
        [
            "Project [public.a.x AS x, public.a.y AS y, public.a.z AS z, public.a.a_only AS a_only, public.b.b_only AS b_only]",
            "  Join [INNER ON (public.a.x = public.b.x) AND (public.a.y = public.b.y)]",
            "    Scan public.a",
            "    Scan public.b",
        ]
        .join("\n")
    );
}

#[test]
fn using_alias_works_in_where_group_by_aggregates_on_and_chained_using() {
    let agg = lower_ok(
        "SELECT j.x, COUNT(j.x) AS cnt, SUM(j.x) AS total \
         FROM a LEFT JOIN b USING (x) AS j \
         WHERE j.x > 0 \
         GROUP BY j.x",
    );
    assert_eq!(
        format!("{}", agg.plan),
        [
            "Project [public.a.x AS x, cnt AS cnt, total AS total]",
            "  Aggregate [group_by: public.a.x; aggs: COUNT(public.a.x) AS cnt, SUM(public.a.x) AS total]",
            "    Filter [public.a.x > 0]",
            "      Join [LEFT ON public.a.x = public.b.x]",
            "        Scan public.a",
            "        Scan public.b",
        ]
        .join("\n")
    );

    let on_clause =
        lower_ok("SELECT j.x, k.k_only FROM a JOIN d USING (x) AS j INNER JOIN k ON j.x = k.x");
    assert_eq!(
        format!("{}", on_clause.plan),
        [
            "Project [public.a.x AS x, k.k_only AS k_only]",
            "  Join [INNER ON public.a.x = k.x]",
            "    Join [INNER ON public.a.x = public.d.x]",
            "      Scan public.a",
            "      Scan public.d",
            "    Scan public.k",
        ]
        .join("\n")
    );

    let chained_star =
        lower_ok("SELECT j.* FROM a LEFT JOIN b USING (x) AS j INNER JOIN k USING (x)");
    assert_eq!(
        format!("{}", chained_star.plan),
        [
            "Project [public.a.x AS x]",
            "  Join [INNER ON public.a.x = public.k.x]",
            "    Join [LEFT ON public.a.x = public.b.x]",
            "      Scan public.a",
            "      Scan public.b",
            "    Scan public.k",
        ]
        .join("\n")
    );
}

#[test]
fn using_alias_rejects_non_using_columns_and_duplicate_table_scopes() {
    let expected_col = ColumnRef::qualified(RelationName::new("j"), ColumnName::new("a_only"));
    let non_using_cases = [
        "SELECT j.a_only FROM a JOIN b USING (x) AS j",
        "SELECT j.x FROM a JOIN b USING (x) AS j WHERE j.a_only > 0",
        "SELECT j.x, COUNT(*) AS cnt FROM a JOIN b USING (x) AS j GROUP BY j.a_only",
        "SELECT SUM(j.a_only) AS total FROM a JOIN b USING (x) AS j",
        "SELECT j.a_only::int AS bad FROM a JOIN b USING (x) AS j",
        "SELECT j.x FROM a JOIN d USING (x) AS j INNER JOIN k ON j.a_only = k.x",
    ];
    for sql in non_using_cases {
        let span =
            assert_ir_err(JOIN_SCHEMA_TOML, sql, &IrError::UnknownColumn(expected_col.clone()));
        assert_eq!(&sql[span.offset..span.offset + span.len], "j.a_only", "`{sql}`");
    }

    let collision_cases = [
        ("SELECT a.x FROM a JOIN b USING (x) AS a", "a"),
        ("SELECT a.x FROM a JOIN b USING (x) AS b", "b"),
        ("SELECT a.x FROM a JOIN d USING (x) AS j JOIN k USING (x) AS j", "j"),
        ("SELECT a.x FROM a JOIN d USING (x) AS j JOIN k AS j ON a.x = j.x", "j"),
    ];
    for (sql, alias) in collision_cases {
        let span = assert_ir_err(
            JOIN_SCHEMA_TOML,
            sql,
            &IrError::DuplicateTableScope(TableQualifier::unqualified(RelationName::new(alias))),
        );
        assert_eq!(&sql[span.offset..span.offset + span.len], alias, "`{sql}`");
        let needle = format!("AS {alias}");
        let expected_offset = sql.rfind(&needle).expect("colliding AS alias") + 3;
        assert_eq!(span.offset, expected_offset, "`{sql}`");
    }
}

#[test]
fn self_join_and_ctes_with_join_using() {
    let self_join = lower_ok(
        "SELECT order_id, a.amount AS left_amount, b.amount AS right_amount \
         FROM orders a JOIN orders b USING (order_id)",
    );
    assert_eq!(
        format!("{}", self_join.plan),
        [
            "Project [a.order_id AS order_id, a.amount AS left_amount, b.amount AS right_amount]",
            "  Join [INNER ON a.order_id = b.order_id]",
            "    Scan public.orders AS a",
            "    Scan public.orders AS b",
        ]
        .join("\n")
    );

    let left_cte = lower_ok(
        "WITH oa AS (SELECT order_id, amount AS left_amount FROM orders) \
         SELECT * FROM oa JOIN orders o USING (order_id)",
    );
    assert_eq!(
        format!("{}", left_cte.plan),
        [
            "Project [oa.order_id AS order_id, oa.left_amount AS left_amount, o.customer_id AS customer_id, o.amount AS amount]",
            "  Join [INNER ON oa.order_id = o.order_id]",
            "    Rename AS oa",
            "      Project [order_id AS order_id, amount AS left_amount]",
            "        Scan public.orders",
            "    Scan public.orders AS o",
        ]
        .join("\n")
    );

    let right_cte = lower_ok(
        "WITH ob AS (SELECT order_id, customer_id AS right_customer FROM orders) \
         SELECT * FROM orders o JOIN ob USING (order_id)",
    );
    assert_eq!(
        format!("{}", right_cte.plan),
        [
            "Project [o.order_id AS order_id, o.customer_id AS customer_id, o.amount AS amount, ob.right_customer AS right_customer]",
            "  Join [INNER ON o.order_id = ob.order_id]",
            "    Scan public.orders AS o",
            "    Rename AS ob",
            "      Project [order_id AS order_id, customer_id AS right_customer]",
            "        Scan public.orders",
        ]
        .join("\n")
    );
}

#[test]
fn cte_on_both_sides_and_quoted_case_sensitive_using_identifiers() {
    let both_ctes = lower_ok(
        "WITH oa AS (SELECT order_id, amount FROM orders), \
         ob AS (SELECT order_id, customer_id FROM orders) \
         SELECT * FROM oa JOIN ob USING (order_id)",
    );
    assert_eq!(
        format!("{}", both_ctes.plan),
        [
            "Project [oa.order_id AS order_id, oa.amount AS amount, ob.customer_id AS customer_id]",
            "  Join [INNER ON oa.order_id = ob.order_id]",
            "    Rename AS oa",
            "      Project [order_id AS order_id, amount AS amount]",
            "        Scan public.orders",
            "    Rename AS ob",
            "      Project [order_id AS order_id, customer_id AS customer_id]",
            "        Scan public.orders",
        ]
        .join("\n")
    );

    let quoted = lower_ok_with(
        CASED_SCHEMA_TOML,
        r#"SELECT * FROM left_items INNER JOIN right_items USING ("Id")"#,
    );
    assert_eq!(
        format!("{}", quoted.plan),
        [
            "Project [public.left_items.Id AS Id, public.left_items.left_val AS left_val, public.right_items.right_val AS right_val]",
            "  Join [INNER ON public.left_items.Id = public.right_items.Id]",
            "    Scan public.left_items",
            "    Scan public.right_items",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&quoted.output_schema.columns),
        vec![
            ("Id", SqlType::Int, false),
            ("left_val", SqlType::Text, false),
            ("right_val", SqlType::Int, false),
        ]
    );

    let unquoted_sql = "SELECT * FROM left_items INNER JOIN right_items USING (Id)";
    let span = assert_join_using_err(
        CASED_SCHEMA_TOML,
        unquoted_sql,
        &JoinUsingError::MissingColumn { column: ColumnName::new("id"), side: JoinSide::Left },
        "column `id` specified in USING clause does not exist in left table",
    );
    assert_eq!(&unquoted_sql[span.offset..span.offset + span.len], "Id");
}

#[test]
fn group_by_accepts_interchangeable_merged_left_and_alias_columns() {
    let expected_plan = [
        "Project [public.a.x AS x, cnt AS cnt]",
        "  Aggregate [group_by: public.a.x; aggs: COUNT(*) AS cnt]",
        "    Join [LEFT ON public.a.x = public.b.x]",
        "      Scan public.a",
        "      Scan public.b",
    ]
    .join("\n");
    let expected_schema = vec![("x", SqlType::Int, false), ("cnt", SqlType::Int, false)];

    let cases = [
        "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x",
        "SELECT a.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x",
        "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY a.x",
        "SELECT j.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) AS j GROUP BY x",
        "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) AS j GROUP BY j.x",
    ];
    for sql in cases {
        let lowered = lower_ok(sql);
        let mut expected = expected_plan.clone();
        if sql.starts_with("SELECT a.x") {
            expected = expected.replacen("Project [public.a.x AS x", "Project [a.x AS x", 1);
        }
        if sql.ends_with("GROUP BY a.x") {
            expected = expected.replacen("group_by: public.a.x", "group_by: a.x", 1);
        }
        assert_eq!(format!("{}", lowered.plan), expected, "`{sql}`");
        assert_eq!(schema_summary(&lowered.output_schema.columns), expected_schema, "`{sql}`");
    }

    let aggs = lower_ok("SELECT COUNT(x) AS c, SUM(x) AS s FROM a LEFT JOIN b USING (x)");
    assert_eq!(
        format!("{}", aggs.plan),
        [
            "Project [c AS c, s AS s]",
            "  Aggregate [aggs: COUNT(public.a.x) AS c, SUM(public.a.x) AS s]",
            "    Join [LEFT ON public.a.x = public.b.x]",
            "      Scan public.a",
            "      Scan public.b",
        ]
        .join("\n")
    );
    assert_eq!(
        schema_summary(&aggs.output_schema.columns),
        vec![("c", SqlType::Int, false), ("s", SqlType::Int, true)]
    );
}

#[test]
fn group_by_rejects_ungrouped_right_column_and_duplicate_merged_key() {
    let ungrouped_cases = [
        ("SELECT b.x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x", "b.x"),
        ("SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY b.x", "x"),
    ];
    for (sql, expected_slice) in ungrouped_cases {
        let err = lower_err(sql);
        let FrontendError::UnsupportedConstruct { construct, .. } = &err else {
            panic!("expected UnsupportedConstruct for `{sql}`, got {err:?}");
        };
        assert_eq!(construct, "ungrouped column `x` in aggregate query", "`{sql}`");
        assert_eq!(span_text(sql, &err), expected_slice, "`{sql}`");
    }

    let dup_key = "SELECT x, COUNT(*) AS cnt FROM a LEFT JOIN b USING (x) GROUP BY x, a.x";
    let span = assert_ir_err(
        JOIN_SCHEMA_TOML,
        dup_key,
        &IrError::DuplicateColumnName(ColumnName::new("x")),
    );
    assert_eq!(&dup_key[span.offset..span.offset + span.len], "a.x");
}

#[test]
fn typed_temporal_expressions_and_casts_on_merged_columns() {
    let eq = lower_ok_with(
        TEMPORAL_SCHEMA_TOML,
        "SELECT ta.id FROM ta JOIN tb USING (event_day) WHERE event_day = '2026-11-01'",
    );
    assert_eq!(
        format!("{}", eq.plan),
        [
            "Project [ta.id AS id]",
            "  Filter [public.ta.event_day = DATE '2026-11-01']",
            "    Join [INNER ON public.ta.event_day = public.tb.event_day]",
            "      Scan public.ta",
            "      Scan public.tb",
        ]
        .join("\n")
    );

    let between = lower_ok_with(
        TEMPORAL_SCHEMA_TOML,
        "SELECT ta.id FROM ta JOIN tb USING (event_day) \
         WHERE event_day BETWEEN '2026-11-01' AND '2026-11-08'",
    );
    assert_eq!(
        format!("{}", between.plan),
        [
            "Project [ta.id AS id]",
            "  Filter [(public.ta.event_day >= DATE '2026-11-01') AND (public.ta.event_day <= DATE '2026-11-08')]",
            "    Join [INNER ON public.ta.event_day = public.tb.event_day]",
            "      Scan public.ta",
            "      Scan public.tb",
        ]
        .join("\n")
    );

    let range = lower_ok_with(
        TEMPORAL_SCHEMA_TOML,
        "SELECT ta.id FROM ta JOIN tb USING (event_day) \
         WHERE event_day <@ daterange('2026-11-01', '2026-11-08')",
    );
    assert_eq!(
        format!("{}", range.plan),
        [
            "Project [ta.id AS id]",
            "  Filter [(public.ta.event_day >= DATE '2026-11-01') AND (public.ta.event_day < DATE '2026-11-08')]",
            "    Join [INNER ON public.ta.event_day = public.tb.event_day]",
            "      Scan public.ta",
            "      Scan public.tb",
        ]
        .join("\n")
    );
}

#[test]
fn same_type_cast_succeeds_and_invalid_cast_fails_on_merged_column() {
    let noop_cast = lower_ok_with(
        TEMPORAL_SCHEMA_TOML,
        "SELECT event_day::date AS d FROM ta JOIN tb USING (event_day)",
    );
    assert_eq!(
        format!("{}", noop_cast.plan),
        [
            "Project [public.ta.event_day AS d]",
            "  Join [INNER ON public.ta.event_day = public.tb.event_day]",
            "    Scan public.ta",
            "    Scan public.tb",
        ]
        .join("\n")
    );
    assert_eq!(schema_summary(&noop_cast.output_schema.columns), vec![("d", SqlType::Date, false)]);

    let bad_cast_sql = "SELECT event_day::timestamp AS ts FROM ta JOIN tb USING (event_day)";
    let err = lower_err_with(TEMPORAL_SCHEMA_TOML, bad_cast_sql);
    let FrontendError::UnsupportedConstruct { construct, .. } = &err else {
        panic!("expected UnsupportedConstruct for `{bad_cast_sql}`, got {err:?}");
    };
    assert!(
        construct.contains("cast of column") && construct.contains("TIMESTAMP"),
        "unexpected construct `{construct}`"
    );
    assert_eq!(span_text(bad_cast_sql, &err), "event_day");
}

#[test]
fn join_using_error_duplicate_and_missing_columns_report_exact_spans() {
    assert_eq!(JoinSide::Left.to_string(), "left");
    assert_eq!(JoinSide::Right.to_string(), "right");

    let dup = "SELECT a.x FROM a JOIN b USING (x, x)";
    let dup_span = assert_join_using_err(
        JOIN_SCHEMA_TOML,
        dup,
        &JoinUsingError::DuplicateColumn(ColumnName::new("x")),
        "column name `x` appears more than once in USING clause",
    );
    assert_eq!(&dup[dup_span.offset..dup_span.offset + dup_span.len], "x");
    assert_eq!(dup_span.offset, dup.rfind('x').expect("second x"));

    let folded_dup = "SELECT a.x FROM a JOIN b USING (x, X)";
    let folded_span = assert_join_using_err(
        JOIN_SCHEMA_TOML,
        folded_dup,
        &JoinUsingError::DuplicateColumn(ColumnName::new("x")),
        "column name `x` appears more than once in USING clause",
    );
    assert_eq!(&folded_dup[folded_span.offset..folded_span.offset + folded_span.len], "X");

    let missing_left = "SELECT a.x FROM a JOIN b USING (b_only)";
    let left_span = assert_join_using_err(
        JOIN_SCHEMA_TOML,
        missing_left,
        &JoinUsingError::MissingColumn { column: ColumnName::new("b_only"), side: JoinSide::Left },
        "column `b_only` specified in USING clause does not exist in left table",
    );
    assert_eq!(&missing_left[left_span.offset..left_span.offset + left_span.len], "b_only");

    let missing_right = "SELECT a.x FROM a JOIN b USING (a_only)";
    let right_span = assert_join_using_err(
        JOIN_SCHEMA_TOML,
        missing_right,
        &JoinUsingError::MissingColumn { column: ColumnName::new("a_only"), side: JoinSide::Right },
        "column `a_only` specified in USING clause does not exist in right table",
    );
    assert_eq!(&missing_right[right_span.offset..right_span.offset + right_span.len], "a_only");
}

#[test]
fn join_using_error_ambiguous_columns_report_exact_spans() {
    let cases = [
        ("SELECT a.x FROM a JOIN b ON a.x = b.x JOIN k USING (x)", "x"),
        ("SELECT a.x FROM a JOIN b USING (x) JOIN d ON a.x = d.x JOIN b b2 USING (x)", "x"),
        ("SELECT a.x FROM a JOIN b USING (x) JOIN c USING (y)", "y"),
    ];
    for (sql, column) in cases {
        let expected_msg =
            format!("common column name `{column}` appears more than once in left table");
        let span = assert_join_using_err(
            JOIN_SCHEMA_TOML,
            sql,
            &JoinUsingError::AmbiguousColumn {
                column: ColumnName::new(column),
                side: JoinSide::Left,
            },
            &expected_msg,
        );
        assert_eq!(&sql[span.offset..span.offset + span.len], column, "`{sql}`");
        assert_eq!(span.offset, sql.rfind(column).expect("USING column"), "`{sql}`");
    }

    let right_ambig =
        JoinUsingError::AmbiguousColumn { column: ColumnName::new("x"), side: JoinSide::Right };
    assert_eq!(
        right_ambig.to_string(),
        "common column name `x` appears more than once in right table"
    );
}

#[test]
fn qualified_using_column_empty_using_and_unsupported_join_kinds() {
    let qualified = "SELECT a.x FROM a JOIN b USING (a.x)";
    let qual_err = lower_err(qualified);
    let FrontendError::UnsupportedConstruct { construct, .. } = &qual_err else {
        panic!("expected UnsupportedConstruct for `{qualified}`, got {qual_err:?}");
    };
    assert_eq!(construct, "qualified column name in JOIN USING");
    let qual_span = require_span(qualified, &qual_err);
    assert_eq!(&qualified[qual_span.offset..qual_span.offset + qual_span.len], "a.x");
    assert_eq!(qual_span.offset, qualified.rfind("a.x").expect("USING a.x"));

    for syntax_err_sql in
        ["SELECT a.x FROM a JOIN b USING ()", "SELECT a.x FROM a CROSS JOIN b USING (x)"]
    {
        let err = lower_err(syntax_err_sql);
        assert!(matches!(err, FrontendError::SqlParse { .. }), "`{syntax_err_sql}`: {err:?}");
        assert_eq!(err.span(), None, "`{syntax_err_sql}`");
    }

    for unsupported_sql in [
        "SELECT a.x FROM a RIGHT JOIN b USING (x)",
        "SELECT a.x FROM a FULL OUTER JOIN b USING (x)",
        "SELECT a.x FROM a NATURAL JOIN b",
    ] {
        let err = lower_err(unsupported_sql);
        assert!(
            matches!(err, FrontendError::UnsupportedConstruct { .. }),
            "`{unsupported_sql}`: {err:?}"
        );
        require_span(unsupported_sql, &err);
    }
}

#[test]
fn unknown_tables_unmerged_duplicates_and_type_mismatches() {
    for unknown_sql in
        ["SELECT b.x FROM ghost JOIN b USING (x)", "SELECT a.x FROM a JOIN ghost USING (x)"]
    {
        let span = assert_ir_err(
            JOIN_SCHEMA_TOML,
            unknown_sql,
            &IrError::UnknownTable(TableQualifier::unqualified(RelationName::new("ghost"))),
        );
        assert_eq!(&unknown_sql[span.offset..span.offset + span.len], "ghost", "`{unknown_sql}`");
    }

    assert_ir_err(
        JOIN_SCHEMA_TOML,
        "SELECT * FROM a JOIN b USING (x)",
        &IrError::DuplicateColumnName(ColumnName::new("y")),
    );
    assert_ir_err(
        JOIN_SCHEMA_TOML,
        "SELECT y FROM a JOIN b USING (x)",
        &IrError::AmbiguousColumn(ColumnName::new("y")),
    );

    let type_cases = [
        ("SELECT ta.id FROM ta JOIN mismatch_text m USING (id)", "id", SqlType::Int, SqlType::Text),
        (
            "SELECT ta.id FROM ta JOIN mismatch_ts m USING (event_day)",
            "event_day",
            SqlType::Date,
            SqlType::Timestamp,
        ),
    ];
    for (sql, column, expected, actual) in type_cases {
        let span = assert_ir_err(
            TEMPORAL_SCHEMA_TOML,
            sql,
            &IrError::TypeMismatch { expected, actual, context: TypeContext::EqualityComparison },
        );
        assert_eq!(&sql[span.offset..span.offset + span.len], column, "`{sql}`");
        assert_eq!(span.offset, sql.rfind(column).expect("USING column"), "`{sql}`");
    }
}
