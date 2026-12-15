#![cfg(test)]

use std::fmt::Write as _;

use sqlws_frontend::{
    CastType, FrontendError, LoweredQuery, RangeError, RangeType, TemporalError,
    parse_and_lower_sql, parse_schema_toml,
};
use sqlws_ir::{IrError, OutputColumn, RelationalExpression, SqlType, TypeContext};

const SCHEMA_TOML: &str = r#"
[session]
time_zone = "+05:00"

[[tables]]
name = "events"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "label", type = "text" },
  { name = "flag", type = "bool" },
  { name = "event_day", type = "date" },
  { name = "local_ts", type = "timestamp" },
  { name = "instant", type = "timestamptz" },
]
"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Postgres16 {
    Casts,
    CannotCast,
}

use Postgres16::{CannotCast as NO, Casts as OK};

const CAST_TYPES: [(&str, CastType); 10] = [
    ("smallint", CastType::SmallInt),
    ("integer", CastType::Int),
    ("bigint", CastType::BigInt),
    ("boolean", CastType::Bool),
    ("text", CastType::Text),
    ("varchar(5)", CastType::Text),
    ("date", CastType::Date),
    ("timestamp", CastType::Timestamp),
    ("timestamptz", CastType::TimestampTz),
    ("numeric", CastType::Numeric),
];

const POSTGRES_16_NULL_CASTS: [[Postgres16; 10]; 10] = [
    [OK, OK, OK, NO, OK, OK, NO, NO, NO, OK],
    [OK, OK, OK, OK, OK, OK, NO, NO, NO, OK],
    [OK, OK, OK, NO, OK, OK, NO, NO, NO, OK],
    [NO, OK, NO, OK, OK, OK, NO, NO, NO, NO],
    [OK, OK, OK, OK, OK, OK, OK, OK, OK, OK],
    [OK, OK, OK, OK, OK, OK, OK, OK, OK, OK],
    [NO, NO, NO, NO, OK, OK, OK, OK, OK, NO],
    [NO, NO, NO, NO, OK, OK, OK, OK, OK, NO],
    [NO, NO, NO, NO, OK, OK, OK, OK, OK, NO],
    [OK, OK, OK, NO, OK, OK, NO, NO, NO, OK],
];

fn lower(sql: &str) -> Result<LoweredQuery, FrontendError> {
    let schema = parse_schema_toml(SCHEMA_TOML).expect("schema should parse");
    parse_and_lower_sql(sql, schema.catalog(), schema.session())
}

fn lower_ok(sql: &str) -> LoweredQuery {
    lower(sql).unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"))
}

fn lower_err(sql: &str) -> FrontendError {
    lower(sql).expect_err("query should fail lowering")
}

fn filter_predicate(plan: &RelationalExpression) -> String {
    match plan {
        RelationalExpression::Filter { predicate, .. } => predicate.to_string(),
        RelationalExpression::Project { input, .. }
        | RelationalExpression::Limit { input, .. }
        | RelationalExpression::Distinct { input }
        | RelationalExpression::Aggregate { input, .. }
        | RelationalExpression::Rename { input, .. } => filter_predicate(input),
        RelationalExpression::Scan { .. } | RelationalExpression::Join { .. } => {
            panic!("expected a Filter in {plan}")
        }
    }
}

fn where_cases(cases: &[&str]) -> String {
    let mut report = String::new();
    for condition in cases {
        let lowered = lower_ok(&format!("SELECT id FROM events WHERE {condition}"));
        let predicate = filter_predicate(&lowered.plan);
        writeln!(report, "{condition}\n  => {predicate}").expect("writing to a String succeeds");
    }
    report
}

fn span_text<'s>(sql: &'s str, err: &FrontendError) -> &'s str {
    let span = err.span().unwrap_or_else(|| panic!("expected a span on {err:?}"));
    &sql[span.offset..span.offset + span.len]
}

fn schema_summary(columns: &[OutputColumn]) -> Vec<(&str, SqlType, bool)> {
    columns.iter().map(|col| (col.name.as_str(), col.ty, col.nullable)).collect()
}

#[test]
fn snapshot_typed_null_casts_to_every_modeled_type() {
    insta::assert_snapshot!(where_cases(&[
        "event_day = NULL::date",
        "instant = CAST(NULL AS timestamptz)",
        "local_ts = NULL::timestamp(3)",
        "local_ts = NULL::timestamp without time zone",
        "instant = NULL::timestamp with time zone",
        "instant = CAST(NULL AS timestamp(0) with time zone)",
        "id = NULL::smallint AND id = NULL::int2",
        "id = NULL::integer AND id = NULL::int AND id = NULL::int4",
        "id = NULL::bigint AND id = NULL::int8",
        "flag = NULL::boolean AND flag = NULL::bool",
        "label = NULL::text",
        "label = NULL::varchar AND label = NULL::varchar(5)",
        "label = NULL::character varying AND label = CAST(NULL AS character varying(3))",
        "event_day = (NULL)::date",
        "NULL::bool",
        "NOT NULL::boolean",
        "NULL::date IS NULL",
        "(id + NULL::int) IS NULL",
    ]));
}

#[test]
fn snapshot_nested_casts_of_typed_null() {
    insta::assert_snapshot!(where_cases(&[
        "instant = NULL::date::timestamptz",
        "event_day = (NULL::timestamptz)::date",
        "local_ts = CAST(CAST(NULL AS date) AS timestamp(0))",
        "event_day = NULL::text::date",
        "label = NULL::date::text",
        "flag = NULL::varchar(3)::boolean",
        "id = NULL::text::bigint",
        "label = NULL::int::varchar(2)",
        "id = NULL::boolean::integer::bigint",
        "id = NULL::smallint::int8",
        "flag = NULL::bool::text::bool",
        "instant = NULL::date::timestamp(3)::text::timestamptz",
    ]));
}

#[test]
fn snapshot_typed_null_types_untyped_literals_and_other_temporal_operands() {
    insta::assert_snapshot!(where_cases(&[
        "NULL::date = '2026-11-01'",
        "'2026-11-01' <> NULL::date",
        "NULL::timestamptz >= '2026-11-01 10:00'",
        "NULL::timestamp(3) < '2026-11-01 10:00:00.5'",
        "NULL::text = 'x'",
        "NULL::varchar(3) = 'abcdef'",
        "event_day < NULL::timestamp",
        "NULL::date < instant",
        "local_ts = NULL::timestamptz",
        "NULL::date < TIMESTAMP '2026-11-01 12:00'",
        "TIMESTAMPTZ '2026-11-01 00:00+00' = NULL::date",
        "NULL::timestamptz <> NULL::date",
        "id = NULL::bigint AND NULL::smallint < id",
        "label = NULL::varchar(2)",
    ]));
}

#[test]
fn snapshot_typed_null_between_bounds() {
    insta::assert_snapshot!(where_cases(&[
        "event_day BETWEEN NULL::date AND '2026-11-08'",
        "NULL::date BETWEEN '2026-11-01' AND '2026-11-08'",
        "instant BETWEEN NULL::date AND '2026-11-08'",
        "local_ts NOT BETWEEN NULL::timestamptz AND DATE '2026-11-08'",
        "'2026-11-03' BETWEEN NULL::date AND event_day",
        "id BETWEEN NULL::bigint AND 5",
    ]));
}

#[test]
fn snapshot_typed_null_range_bounds_and_elements() {
    insta::assert_snapshot!(where_cases(&[
        "event_day <@ daterange(NULL::date, '2026-11-08')",
        "event_day <@ daterange(NULL::date, NULL::date)",
        "instant <@ tstzrange(NULL::date, '2026-11-08')",
        "instant <@ tstzrange('2026-11-01', NULL::timestamp, '[]')",
        "local_ts <@ tsrange(NULL::date, NULL)",
        "NULL::date <@ daterange('2026-11-01', '2026-11-08')",
        "tsrange(NULL, NULL) @> NULL::timestamp",
    ]));
}

#[test]
fn snapshot_typed_null_select_list() {
    let lowered = lower_ok(
        "SELECT NULL::date AS d, CAST(NULL AS timestamp(3)) AS ts, NULL::timestamptz AS tz, \
         NULL::int AS i, NULL::bigint AS b, NULL::bool AS f, NULL::text AS t, \
         NULL::varchar(5) AS v, NULL AS u, NULL::date::timestamptz AS nested, \
         NULL::text::date AS from_text, NULL::date = '2026-11-01' AS compared \
         FROM events",
    );
    insta::assert_snapshot!(lowered.plan.to_string());
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("d", SqlType::Date, true),
            ("ts", SqlType::Timestamp, true),
            ("tz", SqlType::TimestampTz, true),
            ("i", SqlType::Int, true),
            ("b", SqlType::Int, true),
            ("f", SqlType::Bool, true),
            ("t", SqlType::Text, true),
            ("v", SqlType::Text, true),
            ("u", SqlType::Text, true),
            ("nested", SqlType::TimestampTz, true),
            ("from_text", SqlType::Date, true),
            ("compared", SqlType::Bool, true),
        ]
    );
}

#[test]
fn snapshot_typed_null_in_aggregate_select_list() {
    let lowered = lower_ok(
        "SELECT event_day, NULL::date AS no_day, COUNT(*) AS n FROM events GROUP BY event_day",
    );
    insta::assert_snapshot!(lowered.plan.to_string());
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("event_day", SqlType::Date, true),
            ("no_day", SqlType::Date, true),
            ("n", SqlType::Int, false),
        ]
    );
}

#[test]
fn every_type_spelling_projects_its_sql_type() {
    let lowered = lower_ok(
        "SELECT NULL::int2 AS a, NULL::int4 AS b, NULL::int8 AS c, NULL::int AS d, \
         NULL::bool AS e, NULL::character varying AS f, NULL::character varying(3) AS g, \
         NULL::timestamp without time zone AS h, NULL::timestamp with time zone AS i, \
         NULL::timestamptz(0) AS j, NULL::timestamp(7) AS k, \
         CAST(NULL AS varchar(10485760)) AS l, NULL::numeric AS m, NULL::decimal AS n, \
         NULL::dec(3) AS o, NULL::numeric(5,2) AS p FROM events",
    );
    let types: Vec<_> = lowered.output_schema.columns.iter().map(|col| col.ty).collect();
    assert_eq!(
        types,
        vec![
            SqlType::Int,
            SqlType::Int,
            SqlType::Int,
            SqlType::Int,
            SqlType::Bool,
            SqlType::Text,
            SqlType::Text,
            SqlType::Timestamp,
            SqlType::TimestampTz,
            SqlType::TimestampTz,
            SqlType::Timestamp,
            SqlType::Text,
            SqlType::Numeric,
            SqlType::Numeric,
            SqlType::Numeric,
            SqlType::Numeric,
        ]
    );
}

fn assert_null_cast(source: (&str, CastType), target: (&str, CastType), postgres: Postgres16) {
    let ((source_name, source_type), (target_name, target_type)) = (source, target);
    let sql = format!("SELECT NULL::{source_name}::{target_name} AS v FROM events");
    let from = source_type.sql_type();
    let result = lower(&sql);
    if from == SqlType::Int && target_type == CastType::Bool {
        let err = result.expect_err("integer to boolean depends on the integer width");
        assert!(matches!(err, FrontendError::UnsupportedConstruct { .. }), "`{sql}`: {err:?}");
        assert_eq!(span_text(&sql, &err), "NULL", "`{sql}`");
        return;
    }
    match postgres {
        Postgres16::Casts => {
            let lowered = result.unwrap_or_else(|err| panic!("`{sql}` should lower: {err:?}"));
            let summary = schema_summary(&lowered.output_schema.columns);
            assert_eq!(summary, vec![("v", target_type.sql_type(), true)], "`{sql}`");
        }
        Postgres16::CannotCast => {
            let err = result.expect_err("PostgreSQL has no such cast");
            let expected = FrontendError::InvalidCast { from, to: target_type, span: err.span() };
            assert_eq!(err, expected, "`{sql}`");
            assert_eq!(span_text(&sql, &err), "NULL", "`{sql}`");
        }
    }
}

#[test]
fn every_cast_pair_of_typed_null_follows_postgres_16() {
    for (source, row) in CAST_TYPES.into_iter().zip(POSTGRES_16_NULL_CASTS) {
        for (target, postgres) in CAST_TYPES.into_iter().zip(row) {
            assert_null_cast(source, target, postgres);
        }
    }
}

#[test]
fn invalid_casts_of_typed_null_report_postgres_errors_and_spans() {
    let cases = [
        ("SELECT id FROM events WHERE event_day = NULL::int::date", "cannot cast type INT to DATE"),
        (
            "SELECT id FROM events WHERE id = CAST(CAST(NULL AS boolean) AS bigint)",
            "cannot cast type BOOL to BIGINT",
        ),
        (
            "SELECT NULL::timestamptz::int2 AS n FROM events",
            "cannot cast type TIMESTAMPTZ to SMALLINT",
        ),
        ("SELECT id FROM events WHERE (NULL::date)::boolean", "cannot cast type DATE to BOOL"),
        (
            "SELECT id FROM events WHERE instant = NULL::bool::timestamptz",
            "cannot cast type BOOL to TIMESTAMPTZ",
        ),
        ("SELECT NULL::bool::numeric AS n FROM events", "cannot cast type BOOL to NUMERIC"),
        ("SELECT NULL::date::numeric(5,2) AS n FROM events", "cannot cast type DATE to NUMERIC"),
        ("SELECT NULL::numeric::boolean AS f FROM events", "cannot cast type NUMERIC to BOOL"),
    ];
    for (sql, message) in cases {
        let err = lower_err(sql);
        assert!(matches!(err, FrontendError::InvalidCast { .. }), "`{sql}`: {err:?}");
        assert_eq!(err.to_string(), message, "`{sql}`");
        assert_eq!(span_text(sql, &err), "NULL", "`{sql}`");
    }
}

#[test]
fn unsupported_null_casts_report_spans() {
    let cases = [
        ("SELECT NULL::int::bool AS f FROM events", "NULL"),
        ("SELECT NULL::bigint::boolean AS f FROM events", "NULL"),
        ("SELECT NULL::real AS n FROM events", "NULL"),
        ("SELECT NULL::double precision AS n FROM events", "NULL"),
        ("SELECT NULL::char(3) AS c FROM events", "NULL"),
        ("SELECT NULL::bpchar AS c FROM events", "NULL"),
        ("SELECT NULL::json AS j FROM events", "NULL"),
        ("SELECT NULL::time AS t FROM events", "NULL"),
        ("SELECT NULL::interval AS t FROM events", "NULL"),
        ("SELECT NULL::varchar(0) AS v FROM events", "NULL"),
        ("SELECT NULL::varchar(10485761) AS v FROM events", "NULL"),
        ("SELECT NULL::int4(5) AS v FROM events", "NULL"),
        ("SELECT NULL::text(5) AS v FROM events", "NULL"),
        ("SELECT '5'::int AS n FROM events", "'5'"),
        ("SELECT 5::bigint AS n FROM events", "5"),
        ("SELECT TRUE::bool AS f FROM events", "TRUE"),
        ("SELECT id::bigint AS n FROM events", "id"),
        ("SELECT label::text AS t FROM events", "label"),
        ("SELECT (id + 1)::int AS n FROM events", "id + 1"),
    ];
    for (sql, spanned) in cases {
        let err = lower_err(sql);
        assert!(matches!(err, FrontendError::UnsupportedConstruct { .. }), "`{sql}`: {err:?}");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

#[test]
fn integer_to_boolean_is_unsupported_because_int_has_no_width() {
    let err = lower_err("SELECT NULL::integer::boolean AS f FROM events");
    assert_eq!(
        err.to_string(),
        "unsupported SQL construct: cast of INT to BOOL (PostgreSQL casts only a 4-byte integer \
         to boolean, and sqlws INT does not keep the width)"
    );
    let err = lower_err("SELECT NULL::real AS n FROM events");
    assert_eq!(err.to_string(), "unsupported SQL construct: cast to REAL");
}

#[test]
fn typed_null_reads_untyped_literals_and_reports_their_errors() {
    let cases = [
        ("SELECT id FROM events WHERE NULL::date = 'garbage'", "'garbage'", SqlType::Date),
        (
            "SELECT id FROM events WHERE NULL::timestamp(3) < 'not a time'",
            "'not a time'",
            SqlType::Timestamp,
        ),
        (
            "SELECT id FROM events WHERE NULL::date BETWEEN '2026-11-01' AND 'bogus'",
            "'bogus'",
            SqlType::Date,
        ),
    ];
    for (sql, literal, ty) in cases {
        let err = lower_err(sql);
        let FrontendError::InvalidTemporalLiteral { source, .. } = &err else {
            panic!("expected InvalidTemporalLiteral for `{sql}`, got {err:?}");
        };
        assert_eq!(
            source,
            &TemporalError::InvalidSyntax { ty, input: literal.trim_matches('\'').into() }
        );
        assert_eq!(span_text(sql, &err), literal, "`{sql}`");
    }
}

#[test]
fn typed_null_type_mismatches_are_ir_errors_spanning_the_select() {
    let mismatch = |expected, actual, context| IrError::TypeMismatch { expected, actual, context };
    let equality = TypeContext::EqualityComparison;
    let cases = [
        (
            "SELECT id FROM events WHERE NULL::int = label",
            mismatch(SqlType::Int, SqlType::Text, equality),
        ),
        (
            "SELECT id FROM events WHERE label = NULL::date",
            mismatch(SqlType::Text, SqlType::Date, equality),
        ),
        (
            "SELECT id FROM events WHERE NULL::text = event_day",
            mismatch(SqlType::Text, SqlType::Date, equality),
        ),
        (
            "SELECT id FROM events WHERE id = NULL::bool",
            mismatch(SqlType::Int, SqlType::Bool, equality),
        ),
        (
            "SELECT id FROM events WHERE id BETWEEN NULL::date AND 5",
            mismatch(SqlType::Int, SqlType::Date, TypeContext::OrderingComparison),
        ),
        (
            "SELECT id FROM events WHERE NULL::int",
            IrError::PredicateNotBool { actual: SqlType::Int },
        ),
        (
            "SELECT NULL::int = label AS same FROM events",
            mismatch(SqlType::Int, SqlType::Text, equality),
        ),
    ];
    for (sql, expected) in cases {
        let err = lower_err(sql);
        let FrontendError::Ir { source, .. } = &err else {
            panic!("expected an IR error for `{sql}`, got {err:?}");
        };
        assert_eq!(source, &expected, "`{sql}`");
        let spanned = span_text(sql, &err);
        assert!(spanned.starts_with("SELECT ") && sql.starts_with(spanned), "`{sql}`: {spanned}");
    }
}

#[test]
fn typed_null_range_arguments_follow_postgres_function_resolution() {
    let bound = |range, bound| RangeError::BoundType { range, bound };
    let element = |range, element| RangeError::ElementType { range, element };
    let cases = [
        (
            "event_day <@ daterange(NULL::timestamp, NULL)",
            bound(RangeType::DateRange, SqlType::Timestamp),
        ),
        (
            "local_ts <@ tsrange(NULL::timestamptz, NULL)",
            bound(RangeType::TsRange, SqlType::TimestampTz),
        ),
        ("event_day <@ daterange(NULL::int, NULL)", bound(RangeType::DateRange, SqlType::Int)),
        ("event_day <@ daterange(NULL::text, NULL)", bound(RangeType::DateRange, SqlType::Text)),
        (
            "event_day <@ daterange('2026-11-01', NULL::bool)",
            bound(RangeType::DateRange, SqlType::Bool),
        ),
        ("event_day <@ daterange('2026-11-01', NULL, NULL::text)", RangeError::NullBoundFlags),
        ("event_day <@ daterange('2026-11-01', NULL, NULL::varchar)", RangeError::NullBoundFlags),
        (
            "NULL::timestamp <@ daterange('2026-11-01', '2026-11-08')",
            element(RangeType::DateRange, SqlType::Timestamp),
        ),
        (
            "NULL::date <@ tstzrange('2026-11-01', '2026-11-08')",
            element(RangeType::TstzRange, SqlType::Date),
        ),
        ("NULL::int <@ daterange('2026-11-01', NULL)", element(RangeType::DateRange, SqlType::Int)),
    ];
    for (condition, expected) in cases {
        let sql = format!("SELECT id FROM events WHERE {condition}");
        let err = lower_err(&sql);
        let FrontendError::InvalidRange { source, .. } = &err else {
            panic!("expected InvalidRange for `{sql}`, got {err:?}");
        };
        assert_eq!(source, &expected, "`{sql}`");
        assert_eq!(span_text(&sql, &err), "NULL", "`{sql}`");
    }
}
