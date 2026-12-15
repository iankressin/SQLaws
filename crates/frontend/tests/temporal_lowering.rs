#![cfg(test)]

use std::fmt::Write as _;

use sqlws_frontend::{
    FrontendError, LoweredQuery, MalformedRangeDetail, RangeError, RangeType, SchemaSpec,
    TemporalError, parse_and_lower_sql, parse_schema_toml,
};
use sqlws_ir::{IrError, OutputColumn, RelationalExpression, SqlType, TypeContext};

const TEMPORAL_SCHEMA_TOML: &str = r#"
[session]
time_zone = "+05:00"

[[tables]]
name = "int_binance_token_prices"
columns = [
  { name = "token", type = "text", nullable = false },
  { name = "open_time", type = "timestamptz", nullable = false },
  { name = "close_time", type = "timestamptz", nullable = false },
  { name = "open", type = "text" },
  { name = "high", type = "text" },
  { name = "low", type = "text" },
  { name = "close", type = "text" },
]

[[tables]]
name = "events"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "event_day", type = "date" },
  { name = "local_ts", type = "timestamp" },
  { name = "instant", type = "timestamptz" },
]

[[tables]]
name = "shifts"
columns = [
  { name = "event_id", type = "int", nullable = false },
  { name = "starts_on", type = "date", nullable = false },
  { name = "starts_at", type = "timestamptz" },
]
"#;

const UTC_PRICES_SCHEMA_TOML: &str = r#"
[[tables]]
name = "int_binance_token_prices"
columns = [
  { name = "token", type = "text", nullable = false },
  { name = "open_time", type = "timestamptz", nullable = false },
  { name = "close_time", type = "timestamptz", nullable = false },
  { name = "open", type = "text" },
  { name = "high", type = "text" },
  { name = "low", type = "text" },
  { name = "close", type = "text" },
]
"#;

const NAMED_ZONE_SCHEMA_TOML: &str = r#"
[session]
time_zone = "America/Sao_Paulo"

[[tables]]
name = "events"
columns = [
  { name = "event_day", type = "date" },
  { name = "instant", type = "timestamptz" },
]
"#;

fn temporal_schema() -> SchemaSpec {
    parse_schema_toml(TEMPORAL_SCHEMA_TOML).expect("temporal schema should parse")
}

fn lower_with(schema_toml: &str, sql: &str) -> Result<LoweredQuery, FrontendError> {
    let schema = parse_schema_toml(schema_toml).expect("schema should parse");
    parse_and_lower_sql(sql, schema.catalog(), schema.session())
}

fn lower_ok(sql: &str) -> LoweredQuery {
    let schema = temporal_schema();
    parse_and_lower_sql(sql, schema.catalog(), schema.session())
        .unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"))
}

fn lower_err(sql: &str) -> FrontendError {
    let schema = temporal_schema();
    parse_and_lower_sql(sql, schema.catalog(), schema.session())
        .expect_err("query should fail lowering")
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
fn snapshot_motivating_tstzrange_query() {
    let sql = "SELECT token, open_time, close_time, open, high, low, close \
               FROM int_binance_token_prices \
               WHERE token = 'BTC' \
               AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')";
    let lowered = lower_with(UTC_PRICES_SCHEMA_TOML, sql).expect("motivating query should lower");
    insta::assert_snapshot!(lowered.plan.to_string());
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("token", SqlType::Text, false),
            ("open_time", SqlType::TimestampTz, false),
            ("close_time", SqlType::TimestampTz, false),
            ("open", SqlType::Text, true),
            ("high", SqlType::Text, true),
            ("low", SqlType::Text, true),
            ("close", SqlType::Text, true),
        ]
    );
    let in_session_zone = lower_ok(sql);
    assert_eq!(in_session_zone.plan, lowered.plan, "explicit +00 offsets ignore the session zone");
}

#[test]
fn snapshot_typed_literals_and_casts() {
    insta::assert_snapshot!(where_cases(&[
        "event_day = DATE '2026-11-01'",
        "local_ts < TIMESTAMP '2026-11-01 10:00:00.5'",
        "local_ts <> TIMESTAMP WITHOUT TIME ZONE '2026-11-01 10:00'",
        "instant >= TIMESTAMPTZ '2026-11-01 10:00+02'",
        "instant <= TIMESTAMP WITH TIME ZONE '2026-11-01 10:00'",
        "local_ts > TIMESTAMP(3) '2026-11-01 00:00:00.12345'",
        "instant > TIMESTAMPTZ(0) '2026-11-01 00:00:00.5+00'",
        "event_day = '2026-11-01'::date",
        "local_ts = CAST('2026-11-01 10:00:00.129' AS timestamp(2))",
        "instant = CAST('2026-11-01 10:00' AS timestamp(1) with time zone)",
        "local_ts = '2026-11-01 00:00:00.1234567'::timestamp(7)",
        "event_day = TIMESTAMP '2026-11-01 23:59:59'::date",
        "event_day = TIMESTAMPTZ '2026-11-01 22:00+00'::date",
        "local_ts = TIMESTAMPTZ '2026-11-01 22:00+00'::timestamp",
        "instant = DATE '2026-11-01'::timestamptz",
        "instant = TIMESTAMP '2026-11-01 10:00'::timestamptz",
        "local_ts = DATE '2026-11-01'::timestamp(0)",
        "instant = '2026-11-01'::date::timestamptz",
        "event_day = 'infinity'::date AND local_ts > '-infinity'::timestamp",
        "event_day = NULL::date AND instant = CAST(NULL AS timestamptz)",
        "event_day::date = DATE '2026-11-01' AND (instant)::timestamptz(6) IS NULL",
    ]));
}

#[test]
fn snapshot_untyped_literals_take_the_temporal_operand_type() {
    insta::assert_snapshot!(where_cases(&[
        "event_day = '2026-11-01'",
        "'2026-11-01' <> event_day",
        "local_ts < '2026-11-01 10:00'",
        "'2026-11-01 10:00' >= instant",
        "(event_day) > ('2026-11-01')",
        "events.instant <= '2026-11-01 10:00+00'",
        "'2026-11-01' = DATE '2026-11-01'",
    ]));
}

#[test]
fn snapshot_untyped_literals_in_join_on_and_select_list() {
    let lowered = lower_ok(
        "SELECT e.id, s.starts_on >= '2026-11-01' AS upcoming, \
         e.instant < '2026-11-01 12:00' AS before_noon \
         FROM events e \
         INNER JOIN shifts s ON e.id = s.event_id AND s.starts_at > '2026-11-01' \
         WHERE e.local_ts BETWEEN '2026-11-01' AND '2026-11-02'",
    );
    insta::assert_snapshot!(lowered.plan.to_string());
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("id", SqlType::Int, false),
            ("upcoming", SqlType::Bool, false),
            ("before_noon", SqlType::Bool, true),
        ]
    );
}

#[test]
fn snapshot_untyped_literal_in_aggregate_select_list() {
    let lowered = lower_ok(
        "SELECT starts_on, starts_on < '2026-11-01' AS early, COUNT(*) AS shifts \
         FROM shifts GROUP BY starts_on",
    );
    insta::assert_snapshot!(lowered.plan.to_string());
}

#[test]
fn snapshot_cross_type_comparisons_follow_postgres_implicit_casts() {
    insta::assert_snapshot!(where_cases(&[
        "event_day < TIMESTAMP '2026-11-01 12:00'",
        "event_day <= TIMESTAMP '2026-11-01 12:00'",
        "event_day > TIMESTAMP '2026-11-01 12:00'",
        "event_day >= TIMESTAMP '2026-11-01 12:00'",
        "event_day = TIMESTAMP '2026-11-01 12:00'",
        "event_day <> TIMESTAMP '2026-11-01 12:00'",
        "event_day = TIMESTAMP '2026-11-01 00:00'",
        "event_day >= TIMESTAMP '2026-11-01 00:00'",
        "TIMESTAMP '2026-11-01 12:00' > event_day",
        "TIMESTAMP '2026-11-01 12:00' = event_day",
        "event_day < TIMESTAMPTZ '2026-11-01 19:00+00'",
        "event_day < TIMESTAMPTZ '2026-11-01 20:00+00'",
        "event_day >= TIMESTAMPTZ 'infinity'",
        "local_ts = DATE '2026-11-01'",
        "DATE '2026-11-01' < local_ts",
        "local_ts < DATE '294277-01-01'",
        "local_ts > DATE '294277-01-01'",
        "local_ts = DATE '294277-01-01'",
        "instant >= DATE '2026-11-01'",
        "instant < TIMESTAMP '2026-11-01 10:00'",
        "local_ts < TIMESTAMPTZ '2026-11-01 00:00+00'",
        "TIMESTAMPTZ '2026-11-01 00:00+00' <> local_ts",
        "local_ts > TIMESTAMPTZ '294276-12-31 23:00:00+00'",
        "instant > TIMESTAMP '4714-11-24 00:00:00 BC'",
        "DATE '2026-11-01' < TIMESTAMP '2026-11-01 12:00'",
        "TIMESTAMPTZ '2026-11-01 00:00+00' = DATE '2026-11-01'",
    ]));
}

#[test]
fn snapshot_between_and_not_between() {
    insta::assert_snapshot!(where_cases(&[
        "id BETWEEN 1 AND 10",
        "id NOT BETWEEN 1 AND 10",
        "event_day BETWEEN '2026-11-01' AND TIMESTAMP '2026-11-08 12:00'",
        "local_ts NOT BETWEEN DATE '2026-11-01' AND '2026-11-08'",
        "'2026-11-03' BETWEEN event_day AND event_day",
        "instant BETWEEN NULL AND '2026-11-08'",
    ]));
}

#[test]
fn snapshot_range_containment() {
    insta::assert_snapshot!(where_cases(&[
        "instant <@ tstzrange('2026-11-01', '2026-11-08')",
        "tstzrange('2026-11-01', '2026-11-08', '(]') @> instant",
        "instant <@ tstzrange(DATE '2026-11-01', NULL::timestamptz, '[]')",
        "local_ts <@ tsrange(NULL, '2026-11-08 12:00', '()')",
        "local_ts <@ tsrange(NULL, NULL)",
        "local_ts <@ tsrange('2026-11-01 10:00', '2026-11-01 10:00', '[]')",
        "local_ts <@ tsrange('2026-11-01 10:00', '2026-11-01 10:00', '(]')",
        "event_day <@ daterange('2026-11-01', '2026-11-08', '[]')",
        "event_day <@ daterange('2026-11-01', '2026-11-02', '()')",
        "event_day <@ daterange('2026-11-01', '2026-11-01', '(]')",
        "event_day <@ daterange('-infinity', 'infinity', '[]')",
        "event_day <@ daterange('-infinity', 'infinity', '()')",
        "instant <@ '[2026-11-01,2026-11-08)'::tstzrange",
        "instant <@ CAST('(\"2026-11-01 10:00\",]' AS tstzrange)",
        "event_day <@ daterange '[2026-11-01,2026-11-08]'",
        "event_day <@ ' EMPTY '::daterange",
        "local_ts <@ '(,)'::tsrange",
        "NOT (event_day <@ daterange('2026-11-01', NULL))",
        "NULL <@ daterange('2026-11-01', '2026-11-08')",
        "(event_day) <@ (daterange('2026-11-01', '2026-11-08'))",
    ]));
}

#[test]
fn snapshot_range_containment_in_select_list() {
    let lowered = lower_ok(
        "SELECT id, instant <@ tstzrange('2026-11-01', NULL) AS since_november FROM events",
    );
    insta::assert_snapshot!(lowered.plan.to_string());
}

#[test]
fn invalid_temporal_literals_report_the_literal_span() {
    let cases = [
        ("SELECT id FROM events WHERE event_day = 'not a date'", "'not a date'", SqlType::Date),
        (
            "SELECT id FROM events WHERE local_ts < TIMESTAMP '2026-13-01'",
            "'2026-13-01'",
            SqlType::Timestamp,
        ),
        (
            "SELECT id FROM events WHERE instant = 'nope'::timestamptz",
            "'nope'",
            SqlType::TimestampTz,
        ),
        (
            "SELECT id FROM events WHERE event_day BETWEEN 'x' AND '2026-11-01'",
            "'x'",
            SqlType::Date,
        ),
        (
            "SELECT id FROM events WHERE instant <@ tstzrange('2026-11-01', 'later')",
            "'later'",
            SqlType::TimestampTz,
        ),
        ("SELECT id FROM events WHERE event_day = 'today'", "'today'", SqlType::Date),
        (
            "SELECT id FROM events WHERE instant <@ '(2026-11-01, ]'::tstzrange",
            "'(2026-11-01, ]'",
            SqlType::TimestampTz,
        ),
    ];
    for (sql, literal, ty) in cases {
        let err = lower_err(sql);
        let FrontendError::InvalidTemporalLiteral { source, .. } = &err else {
            panic!("expected InvalidTemporalLiteral for `{sql}`, got {err:?}");
        };
        let source_ty = match source {
            TemporalError::InvalidSyntax { ty, .. }
            | TemporalError::FieldOutOfRange { ty, .. }
            | TemporalError::TimeZoneDisplacementOutOfRange { ty, .. }
            | TemporalError::OutOfRange { ty, .. }
            | TemporalError::ClockDependent { ty, .. } => *ty,
            TemporalError::NamedTimeZone { .. } => panic!("unexpected {source:?}"),
        };
        assert_eq!(source_ty, ty, "`{sql}`");
        assert_eq!(span_text(sql, &err), literal, "`{sql}`");
    }
}

#[test]
fn out_of_range_casts_report_the_converted_literal_span() {
    let sql = "SELECT id FROM events WHERE local_ts = DATE '294277-01-01'::timestamp";
    let err = lower_err(sql);
    assert!(
        matches!(
            &err,
            FrontendError::InvalidTemporalLiteral {
                source: TemporalError::OutOfRange { ty: SqlType::Timestamp, .. },
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(span_text(sql, &err), "'294277-01-01'");
}

#[test]
fn timestamptz_casts_to_a_local_date_past_the_timestamp_range() {
    let predicate = |sql: &str| filter_predicate(&lower_ok(sql).plan);
    assert_eq!(
        predicate(
            "SELECT id FROM events WHERE event_day = TIMESTAMPTZ '294276-12-31 23:00+00'::date"
        ),
        predicate("SELECT id FROM events WHERE event_day = DATE '294277-01-01'")
    );
}

#[test]
fn named_time_zones_resolve_literals_and_comparisons_through_the_bundled_tzdb() {
    let cases = [
        ("instant > '2026-11-01 00:00+00'", "instant > TIMESTAMPTZ '2026-11-01 00:00:00+00'"),
        ("instant > '2026-11-01 00:00'", "instant > TIMESTAMPTZ '2026-11-01 03:00:00+00'"),
        ("event_day < TIMESTAMPTZ '2026-11-01 00:00+00'", "event_day <= DATE '2026-10-31'"),
    ];
    for (condition, expected) in cases {
        let sql = format!("SELECT instant FROM events WHERE {condition}");
        let lowered = lower_with(NAMED_ZONE_SCHEMA_TOML, &sql)
            .unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"));
        assert_eq!(filter_predicate(&lowered.plan), expected, "`{sql}`");
    }
}

#[test]
fn infinities_need_no_offset_from_a_named_session_zone() {
    let utc_schema = NAMED_ZONE_SCHEMA_TOML.replace("America/Sao_Paulo", "UTC");
    let sql = "SELECT instant FROM events \
               WHERE instant = DATE 'infinity'::timestamptz \
               AND event_day = TIMESTAMPTZ '-infinity'::date \
               AND instant > TIMESTAMPTZ '-infinity'::timestamp \
               AND event_day < TIMESTAMPTZ 'infinity' \
               AND instant > DATE '-infinity'";
    let lower_predicate = |schema_toml: &str| {
        let lowered = lower_with(schema_toml, sql)
            .unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"));
        filter_predicate(&lowered.plan)
    };
    assert_eq!(lower_predicate(NAMED_ZONE_SCHEMA_TOML), lower_predicate(&utc_schema));
}

#[test]
fn range_errors_report_postgres_messages_and_spans() {
    let cases: [(&str, RangeError, &str); 6] = [
        (
            "SELECT id FROM events WHERE instant <@ tstzrange('2026-11-08', '2026-11-01')",
            RangeError::LowerAboveUpper,
            "tstzrange('2026-11-08', '2026-11-01')",
        ),
        (
            "SELECT id FROM events WHERE event_day <@ '[2026-11-01,2026-11-08'::daterange",
            RangeError::Malformed {
                input: "[2026-11-01,2026-11-08".into(),
                detail: MalformedRangeDetail::UnexpectedEnd,
            },
            "'[2026-11-01,2026-11-08'",
        ),
        (
            "SELECT id FROM events WHERE event_day <@ daterange('2026-11-01', NULL, '[x')",
            RangeError::InvalidBoundFlags { flags: "[x".into() },
            "'[x'",
        ),
        (
            "SELECT id FROM events WHERE event_day <@ daterange('2026-11-01', NULL, NULL)",
            RangeError::NullBoundFlags,
            "NULL",
        ),
        (
            "SELECT id FROM events WHERE event_day <@ tstzrange('2026-11-01', NULL)",
            RangeError::ElementType { range: RangeType::TstzRange, element: SqlType::Date },
            "event_day",
        ),
        (
            "SELECT id FROM events WHERE event_day <@ daterange(TIMESTAMP '2026-11-01', NULL)",
            RangeError::BoundType { range: RangeType::DateRange, bound: SqlType::Timestamp },
            "'2026-11-01'",
        ),
    ];
    for (sql, expected, spanned) in cases {
        let err = lower_err(sql);
        let FrontendError::InvalidRange { source, .. } = &err else {
            panic!("expected InvalidRange for `{sql}`, got {err:?}");
        };
        assert_eq!(source, &expected, "`{sql}`");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
    assert_eq!(
        RangeError::LowerAboveUpper.to_string(),
        "range lower bound must be less than or equal to range upper bound"
    );
}

#[test]
fn untyped_range_elements_resolve_as_ranges_like_postgres() {
    let malformed = "SELECT id FROM events WHERE '2026-11-03' <@ daterange('2026-11-01', NULL)";
    let err = lower_err(malformed);
    assert_eq!(
        err,
        FrontendError::InvalidRange {
            source: RangeError::Malformed {
                input: "2026-11-03".into(),
                detail: MalformedRangeDetail::MissingLeftBracket,
            },
            span: err.span(),
        }
    );
    assert_eq!(span_text(malformed, &err), "'2026-11-03'");
    assert_eq!(
        err.to_string(),
        "malformed range literal: \"2026-11-03\": Missing left parenthesis or bracket."
    );

    let range_literal =
        "SELECT id FROM events WHERE daterange('2026-11-01', NULL) @> '[2026-11-03,)'";
    let err = lower_err(range_literal);
    assert!(matches!(err, FrontendError::UnsupportedConstruct { .. }), "{err:?}");
    assert_eq!(span_text(range_literal, &err), "'[2026-11-03,)'");
}

#[test]
fn unsupported_temporal_constructs_report_spans() {
    let cases = [
        ("SELECT id FROM events WHERE event_day::timestamp > TIMESTAMP '2026-11-01'", "event_day"),
        ("SELECT id FROM events WHERE local_ts::timestamp(3) > TIMESTAMP '2026-11-01'", "local_ts"),
        ("SELECT id FROM events WHERE instant <@ tstzrange(instant, NULL)", "instant"),
        (
            "SELECT id FROM events WHERE instant <@ tstzrange('2026-11-01')",
            "tstzrange('2026-11-01')",
        ),
        ("SELECT id FROM events WHERE instant <@ instant", "instant"),
        ("SELECT id FROM events WHERE event_day = 5::date", "5"),
        ("SELECT id FROM events WHERE (id + 1)::date IS NULL", "id + 1"),
        ("SELECT id FROM events WHERE event_day = TRY_CAST('2026-11-01' AS date)", "'2026-11-01'"),
        ("SELECT id FROM events WHERE '[2026-11-01,)'::daterange IS NULL", "'[2026-11-01,)'"),
        ("SELECT id FROM events WHERE event_day = '10:00'::time", "'10:00'"),
        (
            "SELECT id FROM events WHERE daterange(NULL, NULL) @> '[2026-11-01,)'::daterange",
            "daterange(NULL, NULL) @> '[2026-11-01,)'",
        ),
    ];
    for (sql, spanned) in cases {
        let err = lower_err(sql);
        let FrontendError::UnsupportedConstruct { .. } = &err else {
            panic!("expected UnsupportedConstruct for `{sql}`, got {err:?}");
        };
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

#[test]
fn clock_functions_are_rejected_as_depending_on_the_current_time() {
    let cases = [
        ("SELECT id FROM events WHERE seen_at >= now()", "now", "now"),
        (
            "SELECT id FROM events WHERE seen_at < CURRENT_TIMESTAMP",
            "CURRENT_TIMESTAMP",
            "current_timestamp",
        ),
        ("SELECT id FROM events WHERE event_day = current_date", "current_date", "current_date"),
        ("SELECT id FROM events WHERE seen_at > pg_catalog.now()", "pg_catalog.now", "now"),
        (
            "SELECT clock_timestamp() AS checked_at FROM events",
            "clock_timestamp",
            "clock_timestamp",
        ),
    ];
    for (sql, spanned, name) in cases {
        let err = lower_err(sql);
        let FrontendError::UnsupportedConstruct { construct, .. } = &err else {
            panic!("expected UnsupportedConstruct for `{sql}`, got {err:?}");
        };
        assert_eq!(construct, &format!("`{name}`, which depends on the current time"), "`{sql}`");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

#[test]
fn columns_of_different_temporal_types_stay_a_type_error() {
    let err = lower_err("SELECT id FROM events WHERE event_day < local_ts");
    let FrontendError::Ir { source, .. } = err else {
        panic!("expected an IR type error, got {err:?}");
    };
    assert_eq!(
        source,
        IrError::TypeMismatch {
            expected: SqlType::Date,
            actual: SqlType::Timestamp,
            context: TypeContext::OrderingComparison,
        }
    );
}

#[test]
fn between_symmetric_is_not_parsed_by_sqlparser() {
    let err = lower_err("SELECT id FROM events WHERE id BETWEEN SYMMETRIC 10 AND 1");
    assert!(matches!(err, FrontendError::SqlParse { .. }), "{err:?}");
}

#[test]
fn select_list_temporal_literals_keep_their_types() {
    let lowered = lower_ok(
        "SELECT DATE '2026-11-01' AS d, '2026-11-01 10:00'::timestamp AS ts, \
         CAST('2026-11-01' AS timestamptz) AS tz, '2026-11-01' AS untyped \
         FROM events",
    );
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("d", SqlType::Date, false),
            ("ts", SqlType::Timestamp, false),
            ("tz", SqlType::TimestampTz, false),
            ("untyped", SqlType::Text, false),
        ]
    );
}
