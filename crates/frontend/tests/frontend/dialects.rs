//! Offline cases from `PrestoDB 0.300` with `parse_decimal_literals_as_double = false`.

use sqlws_frontend::{
    FrontendError, IntegerInputs, NumericInputs, SchemaSpec, TextSpan, ValueRequirements,
    parse_schema_toml,
};
use sqlws_ir::{
    ColumnType, Literal, NumericTypmod, RelationalExpression, ScalarExpression, TableName,
};

use crate::common::{
    assert_unsupported, columns, described_ir_error, ir_source, join_wrapped_cells, parse_schema,
    rows, schema_toml, span_text,
};

const SESSION: &str = "[session]\ndialect = 'presto'\ncatalog = 'store'\nschema = 'sales'";
const TABLES: &str = "
Offers(ID int not null, Price int, Amount numeric(3,2) not null, Label text not null, Active bool not null)
Sales.Orders(OrderKey int not null, CustKey int)
";

fn presto() -> SchemaSpec {
    parse_schema(&format!("{SESSION}\n{TABLES}"))
}

fn assert_columns(cases: &str) {
    let schema = presto();
    for [sql, expected] in rows(&join_wrapped_cells(cases)) {
        let query = schema.lower_sql(sql).unwrap_or_else(|err| panic!("{sql}: {err}"));
        assert_eq!(columns(&query.output_schema.columns), expected, "{sql}");
    }
}

#[test]
fn presto_requires_a_catalog_and_schema_and_rejects_postgres_settings() {
    for (settings, key) in [
        ("catalog = 'store'", "schema"),
        ("schema = 'sales'", "catalog"),
        ("catalog = 'store'\nschema = 'sales'\nsearch_path = ['sales']", "search_path"),
        ("catalog = 'store'\nschema = 'sales'\ntime_zone = 'UTC'", "time_zone"),
    ] {
        let input = schema_toml(&format!("[session]\ndialect = 'presto'\n{settings}\n{TABLES}"));
        let error = parse_schema_toml(&input).expect_err(settings);
        assert!(error.to_string().contains(&format!("[session].{key}")), "{error}");
        assert_eq!(span_text(&input, &error), "[session]");
    }
}

#[test]
fn presto_checks_bigint_and_finite_decimal_input_domains() {
    let schema = presto();
    assert_eq!(
        schema.dialect().value_requirements(),
        ValueRequirements {
            integers: IntegerInputs::Bounded { min: i64::MIN, max: i64::MAX },
            numeric: NumericInputs::FiniteDecimal { max_precision: 38 },
        }
    );
    let bounds = parse_schema(&format!("{SESSION}\nt(i numeric(38,0), f numeric(38,38))"));
    let query = bounds.lower_sql("SELECT * FROM t").unwrap();
    let types: Vec<_> = query.output_schema.columns.iter().map(|column| column.ty).collect();
    assert_eq!(
        types,
        [0, 38].map(|s| ColumnType::numeric(Some(NumericTypmod::new(38, s).unwrap())))
    );
    for ty in [
        "numeric",
        "numeric(0,0)",
        "numeric(39,0)",
        "numeric(3,4)",
        "numeric(5,-2)",
        "date",
        "timestamp",
        "timestamptz",
        "opaque",
    ] {
        let input = schema_toml(&format!("{SESSION}\nt(v {ty})"));
        parse_schema_toml(&input).expect_err(ty);
    }
}

#[test]
fn presto_rejects_catalog_collisions_after_folding_and_defaulting() {
    let invalid = |tables: &str| {
        parse_schema_toml(&schema_toml(&format!("{SESSION}\n{tables}"))).expect_err(tables)
    };
    assert_eq!(
        invalid("Offers(id int)\nSALES.offers(id int)"),
        FrontendError::DuplicateTableName(TableName::qualified("sales", "offers"))
    );
    assert_eq!(
        ir_source(&invalid("Offers(ID int, id text)")),
        &described_ir_error("duplicate column id")
    );
}

#[test]
fn presto_resolves_from_suffixes_and_folds_quoted_names_without_splitting_dots() {
    assert_columns(
        r#"
SELECT store.sales.orders.orderkey FROM store.sales.orders WHERE false | orderkey int not null
SELECT store.sales.orders.* FROM store.sales.orders WHERE false | orderkey int not null, custkey int
SELECT sales.orders.orderkey FROM store.sales.orders | orderkey int not null
SELECT sales.orders.* FROM sales.orders | orderkey int not null, custkey int
SELECT orders.orderkey FROM orders | orderkey int not null
SELECT t.orderkey FROM store.sales.orders AS t | orderkey int not null
SELECT x.id FROM offers AS x WHERE label IS NOT NULL | id int not null
SELECT "ORDERKEY" AS "MixedCase" FROM "STORE"."SaLeS"."ORDERS" | mixedcase int not null
SELECT "o.X"."ORDERKEY" AS "a.b" FROM orders "O.x" | a.b int not null
SELECT id AS "table" FROM offers AS "where" | table int not null
SELECT id AS "col.X" FROM offers ORDER BY "Col.x" DESC LIMIT 1 | col.x int not null
SELECT "OFFERS"."ID" AS _a FROM "OFFERS" ORDER BY "_A" | _a int not null
WITH "Q" AS (SELECT id FROM offers) SELECT q."ID" FROM q | id int not null
"#,
    );
}

#[test]
fn presto_reports_the_original_catalog_qualifier_or_colliding_alias() {
    let schema = presto();
    for [sql, expected] in rows(
        r#"
SELECT orderkey FROM wrong.sales.orders | wrong
SELECT wrong.sales.orders.orderkey FROM store.sales.orders | wrong
SELECT wrong.sales.orders.* FROM store.sales.orders | wrong
SELECT 'café' AS s, "OTHER".sales.orders.orderkey FROM store.sales.orders | "OTHER"
SELECT sales.orders.orderkey FROM orders | sales.orders.orderkey
SELECT store.sales.orders.orderkey FROM orders | store.sales.orders.orderkey
SELECT store.sales.orders.orderkey FROM sales.orders | store.sales.orders.orderkey
SELECT store.sales.orders.* FROM orders | store.sales.orders
SELECT sales.orders.* FROM orders | sales.orders
SELECT store.sales.orders.orderkey FROM store.sales.orders t | store.sales.orders.orderkey
SELECT sales.orders.* FROM store.sales.orders AS orders | sales.orders
SELECT id AS A, price AS "a" FROM offers ORDER BY a DESC LIMIT 1 | a
SELECT a.id FROM offers A JOIN offers "a" ON true | "a"
WITH Q AS (SELECT id FROM offers), "q" AS (SELECT id FROM offers) SELECT id FROM q | "q"
WITH q AS (SELECT sales.offers.id FROM offers) SELECT id FROM q | sales.offers.id
WITH q AS (SELECT id FROM offers) SELECT sales.q.id FROM q | sales.q.id
SELECT COUNT(store.sales.offers.id) AS n FROM offers | store.sales.offers.id
SELECT id FROM offers WHERE COALESCE(sales.offers.price, 0) = 9 | sales.offers.price
SELECT id FROM offers ORDER BY store.sales.offers.id LIMIT 1 | store.sales.offers.id
"#,
    ) {
        let error = schema.lower_sql(sql).expect_err(sql);
        assert_eq!(span_text(sql, &error), expected, "{sql}: {error}");
    }
}

#[test]
fn presto_keeps_rejecting_join_forms_outside_its_supported_subset() {
    let schema = presto();
    for [sql, construct, spanned] in rows("
SELECT a.id FROM offers a CROSS JOIN offers b | unsupported JOIN type (only INNER JOIN and LEFT JOIN are supported) | offers b
SELECT a.id FROM offers a RIGHT JOIN offers b ON a.id = b.id | unsupported JOIN type (only INNER JOIN and LEFT JOIN are supported) | a.id = b.id
SELECT a.id FROM offers a FULL JOIN offers b ON a.id = b.id | unsupported JOIN type (only INNER JOIN and LEFT JOIN are supported) | a.id = b.id
SELECT a.id FROM offers a, offers b | comma-separated FROM (implicit cross join) | offers b
SELECT a.id FROM offers a NATURAL JOIN offers b | NATURAL JOIN | offers b
SELECT a.id FROM offers a JOIN offers b USING (id) | JOIN USING in presto | id
") {
        let error = schema.lower_sql(sql).expect_err(sql);
        assert_unsupported(sql, &error, construct, spanned);
    }
}

#[test]
fn presto_scalars_and_aggregates_preserve_types_and_nullability() {
    assert_columns("
SELECT 'a''b' AS s, COALESCE(price, 0) AS x, label = 'a' AS eq, price IS NULL AS missing FROM offers
  => s text not null, x int not null, eq bool not null, missing bool not null
SELECT active = TRUE AS b, id != 2 AS different FROM offers | b bool not null, different bool not null
SELECT price BETWEEN 1 AND 9 AS in_range, price IN (NULL,9) AS listed FROM offers
  => in_range bool, listed bool
SELECT amount = 2.50 AS exact FROM offers | exact bool not null
SELECT 2.50 = 0.00 AS a, 0.00 = 2.50 AS b FROM offers | a bool not null, b bool not null
SELECT 2.50 IN (0.00, 2.50) AS a FROM offers | a bool not null
SELECT CAST(price AS BIGINT) AS p, CAST(1 AS BIGINT) AS i, CAST(NULL AS BIGINT) AS z FROM offers
  => p int, i int not null, z int
SELECT 9223372036854775807 AS b FROM offers | b int not null
SELECT a.id, b.label FROM offers a LEFT JOIN offers b ON a.id = b.id WHERE a.id = 1
  => id int not null, label text
SELECT COUNT(*) AS n, COUNT(price) AS nn, COUNT(DISTINCT amount) AS different FROM offers
  => n int not null, nn int not null, different int not null
SELECT COUNT(*) AS n, MIN(price) AS lo, MAX(amount) AS hi FROM offers WHERE false
  => n int not null, lo int, hi numeric
SELECT amount, COUNT(*) AS n FROM offers GROUP BY amount | amount numeric not null, n int not null
");
}

#[test]
fn presto_decimal_literals_casts_and_extrema_keep_precision_and_scale() {
    let schema = presto();
    for (expr, precision, scale) in [
        ("0.01", 2, 2),
        ("001.20", 3, 2),
        ("-0.10", 2, 2),
        ("0.", 1, 0),
        ("DECIMAL '0.000'", 3, 3),
        ("DECIMAL '123.00'", 5, 2),
        ("DECIMAL '-1.25'", 3, 2),
        ("CAST(NULL AS DECIMAL(38,38))", 38, 38),
        ("CAST('0' AS DECIMAL(38,38))", 38, 38),
        ("CAST(0.0 AS DECIMAL(38,38))", 38, 38),
        ("CAST(0 AS DECIMAL(38,37))", 38, 37),
        ("CAST(1 AS DECIMAL(5,3))", 5, 3),
        ("MIN(amount)", 3, 2),
        ("MAX(amount)", 3, 2),
    ] {
        let sql = format!("SELECT {expr} AS d FROM offers WHERE false");
        let query = schema.lower_sql(&sql).unwrap_or_else(|err| panic!("{sql}: {err}"));
        let modifier = NumericTypmod::new(precision, scale).unwrap();
        assert_eq!(query.output_schema.columns[0].ty, ColumnType::numeric(Some(modifier)), "{sql}");
    }
}

#[test]
fn presto_decimal_boundaries_preserve_all_38_digits() {
    let schema = presto();
    for (prefix, scale) in [("", 0), ("0.", 38)] {
        let digits = format!("{prefix}{}", "9".repeat(38));
        let sql = format!("SELECT CAST('{digits}' AS DECIMAL(38,{scale})) AS d FROM offers");
        let query = schema.lower_sql(&sql).unwrap();
        let RelationalExpression::Project { items, .. } = query.plan else { panic!("{sql}") };
        let ScalarExpression::Literal(Literal::Numeric(value)) = &items[0].expr else {
            panic!("{sql}")
        };
        assert_eq!(value.to_string(), digits, "{sql}");
        assert_eq!(
            query.output_schema.columns[0].ty.typmod,
            Some(NumericTypmod::new(38, scale).unwrap())
        );
    }
}

#[test]
fn presto_rejects_invalid_literals_modifiers_and_comparisons() {
    let schema = presto();
    for expression in [
        "CAST('999999999999999999999999999999999999999' AS DECIMAL(38,0))",
        "CAST('1000' AS DECIMAL(3,0))",
        "CAST(1 AS DECIMAL(39,2))",
        "CAST(0 AS DECIMAL(3,4))",
        "CAST(42 AS DECIMAL(5,-2))",
        "DECIMAL '99999999999999999999999999999999999999' = CAST(0 AS DECIMAL(3,2))",
        "CAST(0 AS DECIMAL(38,38))",
        "CAST(0. AS DECIMAL(38,38))",
        "0 = CAST(0.10 AS DECIMAL(38,38))",
        "0.0 IN (1., CAST(0.1 AS DECIMAL(38,38)))",
        "0.0 IN (CAST(0.01 AS DECIMAL(38,38)), amount)",
        "0.0 BETWEEN CAST(-0.01 AS DECIMAL(38,38)) AND amount",
        "price = TRUE",
        "price = '9'",
        "active IN (TRUE, 9)",
        "amount = '2.50'",
        "CAST('NaN' AS DECIMAL(3,2))",
        "CAST('Infinity' AS DECIMAL(3,2))",
    ] {
        let sql = format!("SELECT {expression} AS x FROM offers");
        schema.lower_sql(&sql).expect_err(&sql);
    }
}

#[test]
fn presto_refuses_unmodeled_results_rounding_and_coercions() {
    let schema = presto();
    for expression in [
        "NULL",
        "COALESCE(NULL,NULL)",
        "TIMESTAMP '2024-12-31 23:59:59'",
        "id + 1",
        "id / price",
        "SUM(id)",
        "AVG(price)",
        "SUM(amount)",
        "AVG(amount)",
        "price = amount",
        "MIN(amount) = COUNT(*)",
        "CAST(id AS INTEGER)",
        "CAST(id AS DECIMAL(12,2))",
        "CAST(amount AS BIGINT)",
        "CAST(amount AS DECIMAL(3,1))",
        "CAST(amount AS DECIMAL(5,3))",
        "CAST(1.235 AS DECIMAL(4,2))",
        "CAST(1.25 AS BIGINT)",
        "CAST(1 AS DECIMAL)",
    ] {
        let sql = format!("SELECT {expression} AS x FROM offers");
        let error = schema.lower_sql(&sql).expect_err(&sql);
        span_text(&sql, &error);
    }
}

#[test]
fn presto_names_the_conditional_values_it_refuses() {
    let schema = presto();
    schema.lower_sql("SELECT COALESCE(price, 0) AS x FROM offers").unwrap();
    for (expression, construct) in [
        ("COALESCE(price, id, 0)", "COALESCE with more than two arguments in presto"),
        ("CASE WHEN id > 1 THEN id END", "CASE expression in presto"),
        ("CASE id WHEN 1 THEN price ELSE id END", "CASE expression in presto"),
        ("NULLIF(price, 0)", "NULLIF as a value in presto"),
    ] {
        let sql = format!("SELECT {expression} AS x FROM offers");
        let error = schema.lower_sql(&sql).expect_err(&sql);
        assert!(error.to_string().contains(construct), "{sql}: {error}");
        span_text(&sql, &error);
    }
}

#[test]
fn presto_refuses_expressions_and_filters_in_aggregates_and_grouping() {
    let schema = presto();
    for [sql, construct, spanned] in rows(
        "
SELECT MAX(COALESCE(id, 0)) AS n FROM offers | non-column argument to MAX | COALESCE(id, 0
SELECT COUNT(id = 1) AS n FROM offers | non-column argument to COUNT | id = 1
SELECT MAX(COUNT(*)) AS n FROM offers | nested aggregate inside MAX | COUNT
SELECT COUNT(*) AS n FROM offers GROUP BY id = 1 | GROUP BY expression (only column references are supported) | id = 1
SELECT COUNT(*) AS n FROM offers GROUP BY (id) | GROUP BY expression (only column references are supported) | id
",
    ) {
        assert_unsupported(sql, &schema.lower_sql(sql).expect_err(sql), construct, spanned);
    }
    let filtered = schema.lower_sql("SELECT COUNT(*) FILTER (WHERE id > 1) AS n FROM offers");
    assert!(matches!(filtered, Err(FrontendError::SqlParse { .. })), "{filtered:?}");
}

#[test]
fn presto_rejects_having_in_grouped_and_global_queries() {
    let schema = presto();
    for [sql, spanned] in rows(
        "
SELECT price FROM offers GROUP BY price HAVING COUNT(*) > 1 | COUNT(*) > 1
SELECT COUNT(*) AS n FROM offers HAVING MAX(amount) > 1.00 | MAX(amount) > 1.00
",
    ) {
        let error = schema.lower_sql(sql).expect_err(sql);
        assert_unsupported(sql, &error, "HAVING in presto", spanned);
    }
}

#[test]
fn presto_rejects_foreign_syntax_and_requires_aliases_for_computed_outputs() {
    let schema = presto();
    for sql in [
        "SELECT `id` FROM offers",
        "SELECT id table FROM offers",
        "SELECT id FROM offers table",
        "SELECT id AS 'result' FROM offers",
        "SELECT id 'result' FROM offers",
        "SELECT id FROM offers AS 't'",
        "SELECT id FROM 'offers'",
        "SELECT id FROM offers; ;",
        "SELECT id AS col@x FROM offers",
        "SELECT id AS col:x FROM offers",
        "SELECT id AS ü FROM offers",
        "SELECT id::bigint AS n FROM offers",
        "SELECT id * 2 AS n FROM offers",
        "SELECT 1_000 AS n FROM offers",
        "SELECT E'abc' AS s FROM offers",
        "SELECT $$abc$$ AS s FROM offers",
        "SELECT label ILIKE 'a' AS b FROM offers",
        "SELECT id FROM offers WHERE price NOT NULL",
        "SELECT id FROM offers ORDER BY id LIMIT (1)",
        "SELECT $1 AS n FROM offers",
        "SELECT COALESCE(price, 0) FROM offers",
        "SELECT COUNT(*) FROM offers",
    ] {
        schema.lower_sql(sql).expect_err(sql);
    }
}

#[test]
fn presto_rejects_every_set_operation() {
    let schema = presto();
    for operator in ["UNION ALL", "UNION", "INTERSECT", "EXCEPT"] {
        let sql = format!("SELECT id FROM offers {operator} SELECT price FROM offers");
        for sql in [sql.clone(), format!("WITH u AS ({sql}) SELECT id FROM u")] {
            let error = schema.lower_sql(&sql).expect_err(&sql);
            let message = "unsupported SQL construct: \
                           set operation (UNION/INTERSECT/EXCEPT) in presto";
            assert_eq!(error.to_string(), message, "{sql}");
        }
    }
}

#[test]
fn presto_rejects_cutoffs_per_group() {
    let numbered =
        "SELECT id, row_number() OVER (PARTITION BY price ORDER BY id) AS rn FROM offers";
    for (sql, construct) in [
        ("SELECT DISTINCT ON (id) id FROM offers ORDER BY id", "SELECT DISTINCT ON in presto"),
        (numbered, "window function (OVER)"),
        (
            &format!("WITH r AS ({numbered}) SELECT id FROM r WHERE rn = 1"),
            "window function (OVER)",
        ),
        (&format!("SELECT r.id FROM ({numbered}) AS r WHERE rn = 1"), "subquery in FROM in presto"),
    ] {
        let error = presto().lower_sql(sql).expect_err(sql);
        assert_eq!(error.to_string(), format!("unsupported SQL construct: {construct}"), "{sql}");
    }
}

#[test]
fn presto_rejects_scalar_subqueries_and_select_without_from() {
    let schema = presto();
    for (sql, construct) in [
        ("SELECT (SELECT COUNT(*) FROM offers) AS n FROM offers", "scalar subquery in presto"),
        (
            "SELECT id FROM offers WHERE (SELECT COUNT(*) FROM offers) < 3",
            "scalar subquery in presto",
        ),
        (
            "SELECT id FROM offers WHERE id = (SELECT MAX(id) FROM offers)",
            "scalar subquery in presto",
        ),
        (
            "SELECT o.id, (SELECT COUNT(*) FROM offers i WHERE i.id = o.id) AS n FROM offers o",
            "scalar subquery in presto",
        ),
        ("SELECT 1 AS n", "SELECT without FROM in presto"),
        ("SELECT (SELECT COUNT(*) FROM offers) AS n", "SELECT without FROM in presto"),
    ] {
        let error = schema.lower_sql(sql).expect_err(sql).to_string();
        assert_eq!(error, format!("unsupported SQL construct: {construct}"), "`{sql}`");
    }
}

#[test]
fn presto_rejects_from_subqueries_and_column_alias_lists() {
    let schema = presto();
    for [sql, construct, spanned] in rows(
        "
SELECT t.id FROM (SELECT id FROM offers) t | subquery in FROM in presto | SELECT id FROM offers
SELECT o.id FROM offers o JOIN (SELECT id FROM offers) t ON o.id = t.id | subquery in FROM in presto | SELECT id FROM offers
SELECT a FROM offers AS o (a) | column alias list in presto | o (a
WITH t (a) AS (SELECT id FROM offers) SELECT a FROM t | column alias list in presto | t (a
",
    ) {
        let error = schema.lower_sql(sql).expect_err(sql);
        assert_eq!(error.to_string(), format!("unsupported SQL construct: {construct}"), "{sql}");
        assert_eq!(span_text(sql, &error), spanned, "{sql}");
    }
}

#[test]
fn presto_token_errors_preserve_original_byte_offsets() {
    let schema = presto();
    let sql = "SELECT price FROM offers WHERE price IS NOT NULL -- note\r OR TRUE";
    let error = schema.lower_sql(sql).expect_err(sql);
    assert_eq!(span_text(sql, &error), "\r");
    schema.lower_sql(&sql.replace('\r', "\r\n")).unwrap();
    for [sql, token] in rows(
        "
SELECT 'é?' AS s, ? AS n FROM offers | ?
SELECT id FROM offers ORDER BY id LIMIT ? | ?
SELECT id == 1 AS b FROM offers | ==
SELECT id FROM offers WHERE price ISNULL | ISNULL
SELECT id FROM offers WHERE price NOTNULL | NOTNULL
SELECT 1kg FROM offers | kg
SELECT 1e3 AS x FROM offers | 1e3
SELECT 9223372036854775808 AS x FROM offers | 9223372036854775808
SELECT -9223372036854775808 AS x FROM offers | 9223372036854775808
",
    ) {
        let error = schema.lower_sql(sql).expect_err(sql);
        let expected = TextSpan { offset: sql.rfind(token).unwrap(), len: token.len() };
        assert_eq!(error.span(), Some(expected), "{sql}: {error}");
    }
}

#[test]
fn presto_preserves_count_modifiers_and_defaults_to_nulls_last_in_both_directions() {
    let schema = presto();
    for [sql, fragment] in rows("
SELECT COUNT(DISTINCT amount) AS n FROM offers | COUNT(DISTINCT amount)
SELECT COUNT(ALL price) AS n FROM offers | COUNT(price)
SELECT price FROM offers ORDER BY price LIMIT 1 | Limit 1 [price ASC NULLS LAST]
SELECT price FROM offers ORDER BY price ASC LIMIT 1 | Limit 1 [price ASC NULLS LAST]
SELECT price FROM offers ORDER BY price DESC LIMIT 1 | Limit 1 [price DESC NULLS LAST]
SELECT price FROM offers ORDER BY price DESC NULLS FIRST LIMIT 1 | Limit 1 [price DESC NULLS FIRST]
SELECT id FROM offers ORDER BY amount, id DESC LIMIT 1 | Limit 1 [amount ASC NULLS LAST, id DESC NULLS LAST]
SELECT id FROM offers ORDER BY id LIMIT 0 | Limit 0 [id ASC NULLS LAST]
") {
        let plan = schema.lower_sql(sql).unwrap().plan.to_string();
        assert!(plan.contains(fragment), "{sql}: {plan}");
    }
}
