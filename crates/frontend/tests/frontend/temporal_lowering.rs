use sqlws_frontend::{FrontendError, TemporalError};

use crate::common::{
    assert_unsupported, assert_unsupported_span, assert_where_rows, lower_err, lower_ok,
    plan_report, rows, sections, span_text,
};

const TEMPORAL: &str = "
[session]
time_zone = \"+05:00\"
events(id int not null, event_day date, local_ts timestamp, instant timestamptz)
shifts(event_id int not null, starts_on date not null, starts_at timestamptz)
";

const UTC_PRICES: &str = "int_binance_token_prices(token text not null, \
                          open_time timestamptz not null, close_time timestamptz not null, \
                          open text, high text, low text, close text)";

const MOTIVATING_QUERY: &str = "SELECT token, open_time, close_time, open, high, low, close \
                                FROM int_binance_token_prices \
                                WHERE token = 'BTC' \
                                AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')";

const SELECT_LIST_QUERIES: [&str; 4] = [
    "SELECT e.id, s.starts_on >= '2026-11-01' AS upcoming, \
     e.instant < '2026-11-01 12:00' AS before_noon \
     FROM events e \
     INNER JOIN shifts s ON e.id = s.event_id AND s.starts_at > '2026-11-01' \
     WHERE e.local_ts BETWEEN '2026-11-01' AND '2026-11-02'",
    "SELECT starts_on, starts_on < '2026-11-01' AS early, COUNT(*) AS shifts \
     FROM shifts GROUP BY starts_on",
    "SELECT id, instant <@ tstzrange('2026-11-01', NULL) AS since_november FROM events",
    "SELECT DATE '2026-11-01' AS d, '2026-11-01 10:00'::timestamp AS ts, \
     CAST('2026-11-01' AS timestamptz) AS tz, '2026-11-01' AS untyped \
     FROM events",
];

#[test]
fn snapshot_temporal_plans() {
    insta::assert_snapshot!(sections([
        ("motivating tstzrange query", plan_report(UTC_PRICES, &[MOTIVATING_QUERY])),
        ("temporal select lists", plan_report(TEMPORAL, &SELECT_LIST_QUERIES)),
    ]));
}

#[test]
fn explicit_offsets_ignore_the_session_zone() {
    let schema_in_session_zone = format!("[session]\ntime_zone = \"+05:00\"\n{UTC_PRICES}");
    let in_session_zone = lower_ok(&schema_in_session_zone, MOTIVATING_QUERY);
    assert_eq!(in_session_zone.plan, lower_ok(UTC_PRICES, MOTIVATING_QUERY).plan);
}

const TYPED_LITERALS_AND_CASTS: &str = "
event_day = DATE '2026-11-01' | event_day = DATE '2026-11-01'
local_ts < TIMESTAMP '2026-11-01 10:00:00.5' | local_ts < TIMESTAMP '2026-11-01 10:00:00.5'
local_ts <> TIMESTAMP WITHOUT TIME ZONE '2026-11-01 10:00' | local_ts != TIMESTAMP '2026-11-01 10:00:00'
instant >= TIMESTAMPTZ '2026-11-01 10:00+02' | instant >= TIMESTAMPTZ '2026-11-01 08:00:00+00'
instant <= TIMESTAMP WITH TIME ZONE '2026-11-01 10:00' | instant <= TIMESTAMPTZ '2026-11-01 05:00:00+00'
local_ts > TIMESTAMP(3) '2026-11-01 00:00:00.12345' | local_ts > TIMESTAMP '2026-11-01 00:00:00.123'
instant > TIMESTAMPTZ(0) '2026-11-01 00:00:00.5+00' | instant > TIMESTAMPTZ '2026-11-01 00:00:01+00'
event_day = '2026-11-01'::date | event_day = DATE '2026-11-01'
local_ts = CAST('2026-11-01 10:00:00.129' AS timestamp(2)) | local_ts = TIMESTAMP '2026-11-01 10:00:00.13'
instant = CAST('2026-11-01 10:00' AS timestamp(1) with time zone) | instant = TIMESTAMPTZ '2026-11-01 05:00:00+00'
local_ts = '2026-11-01 00:00:00.1234567'::timestamp(7) | local_ts = TIMESTAMP '2026-11-01 00:00:00.123457'
event_day = TIMESTAMP '2026-11-01 23:59:59'::date | event_day = DATE '2026-11-01'
event_day = TIMESTAMPTZ '2026-11-01 22:00+00'::date | event_day = DATE '2026-11-02'
event_day = TIMESTAMPTZ '294276-12-31 23:00+00'::date | event_day = DATE '294277-01-01'
event_day = DATE '294277-01-01' | event_day = DATE '294277-01-01'
local_ts = TIMESTAMPTZ '2026-11-01 22:00+00'::timestamp | local_ts = TIMESTAMP '2026-11-02 03:00:00'
instant = DATE '2026-11-01'::timestamptz | instant = TIMESTAMPTZ '2026-10-31 19:00:00+00'
instant = TIMESTAMP '2026-11-01 10:00'::timestamptz | instant = TIMESTAMPTZ '2026-11-01 05:00:00+00'
local_ts = DATE '2026-11-01'::timestamp(0) | local_ts = TIMESTAMP '2026-11-01 00:00:00'
instant = '2026-11-01'::date::timestamptz | instant = TIMESTAMPTZ '2026-10-31 19:00:00+00'
event_day = 'infinity'::date AND local_ts > '-infinity'::timestamp | (event_day = DATE 'infinity') AND (local_ts > TIMESTAMP '-infinity')
event_day = NULL::date AND instant = CAST(NULL AS timestamptz) | (event_day = NULL::DATE) AND (instant = NULL::TIMESTAMPTZ)
event_day::date = DATE '2026-11-01' AND (instant)::timestamptz(6) IS NULL | (event_day = DATE '2026-11-01') AND (instant IS NULL)
";

const UNTYPED_LITERALS_TAKE_THE_TEMPORAL_OPERAND_TYPE: &str = "
event_day = '2026-11-01' | event_day = DATE '2026-11-01'
'2026-11-01' <> event_day | DATE '2026-11-01' != event_day
local_ts < '2026-11-01 10:00' | local_ts < TIMESTAMP '2026-11-01 10:00:00'
'2026-11-01 10:00' >= instant | TIMESTAMPTZ '2026-11-01 05:00:00+00' >= instant
(event_day) > ('2026-11-01') | event_day > DATE '2026-11-01'
events.instant <= '2026-11-01 10:00+00' | events.instant <= TIMESTAMPTZ '2026-11-01 10:00:00+00'
'2026-11-01' = DATE '2026-11-01' | DATE '2026-11-01' = DATE '2026-11-01'
";

const CROSS_TYPE_COMPARISONS_FOLLOW_IMPLICIT_CASTS: &str = "
event_day < TIMESTAMP '2026-11-01 12:00' | event_day <= DATE '2026-11-01'
event_day <= TIMESTAMP '2026-11-01 12:00' | event_day <= DATE '2026-11-01'
event_day > TIMESTAMP '2026-11-01 12:00' | event_day >= DATE '2026-11-02'
event_day >= TIMESTAMP '2026-11-01 12:00' | event_day >= DATE '2026-11-02'
event_day = TIMESTAMP '2026-11-01 12:00' | event_day < DATE '-infinity'
event_day <> TIMESTAMP '2026-11-01 12:00' | event_day >= DATE '-infinity'
event_day = TIMESTAMP '2026-11-01 00:00' | event_day = DATE '2026-11-01'
event_day >= TIMESTAMP '2026-11-01 00:00' | event_day >= DATE '2026-11-01'
TIMESTAMP '2026-11-01 12:00' > event_day | DATE '2026-11-01' >= event_day
TIMESTAMP '2026-11-01 12:00' = event_day | DATE '-infinity' > event_day
event_day < TIMESTAMPTZ '2026-11-01 19:00+00' | event_day < DATE '2026-11-02'
event_day < TIMESTAMPTZ '2026-11-01 20:00+00' | event_day <= DATE '2026-11-02'
event_day >= TIMESTAMPTZ 'infinity' | event_day >= DATE 'infinity'
local_ts = DATE '2026-11-01' | local_ts = TIMESTAMP '2026-11-01 00:00:00'
DATE '2026-11-01' < local_ts | TIMESTAMP '2026-11-01 00:00:00' < local_ts
local_ts < DATE '294277-01-01' | local_ts <= TIMESTAMP '294276-12-31 23:59:59.999999'
local_ts > DATE '294277-01-01' | local_ts >= TIMESTAMP 'infinity'
local_ts = DATE '294277-01-01' | local_ts < TIMESTAMP '-infinity'
instant >= DATE '2026-11-01' | instant >= TIMESTAMPTZ '2026-10-31 19:00:00+00'
instant < TIMESTAMP '2026-11-01 10:00' | instant < TIMESTAMPTZ '2026-11-01 05:00:00+00'
local_ts < TIMESTAMPTZ '2026-11-01 00:00+00' | local_ts < TIMESTAMP '2026-11-01 05:00:00'
TIMESTAMPTZ '2026-11-01 00:00+00' <> local_ts | TIMESTAMP '2026-11-01 05:00:00' != local_ts
local_ts > TIMESTAMPTZ '294276-12-31 23:00:00+00' | local_ts >= TIMESTAMP 'infinity'
instant > TIMESTAMP '4714-11-24 00:00:00 BC' | instant >= TIMESTAMPTZ '4714-11-24 00:00:00+00 BC'
DATE '2026-11-01' < TIMESTAMP '2026-11-01 12:00' | TIMESTAMP '2026-11-01 00:00:00' < TIMESTAMP '2026-11-01 12:00:00'
TIMESTAMPTZ '2026-11-01 00:00+00' = DATE '2026-11-01' | TIMESTAMPTZ '2026-11-01 00:00:00+00' = TIMESTAMPTZ '2026-10-31 19:00:00+00'
";

const BETWEEN_AND_NOT_BETWEEN: &str = "
id BETWEEN 1 AND 10 | (id >= 1) AND (id <= 10)
id NOT BETWEEN 1 AND 10 | NOT ((id >= 1) AND (id <= 10))
event_day BETWEEN '2026-11-01' AND TIMESTAMP '2026-11-08 12:00' | (event_day >= DATE '2026-11-01') AND (event_day <= DATE '2026-11-08')
local_ts NOT BETWEEN DATE '2026-11-01' AND '2026-11-08' | NOT ((local_ts >= TIMESTAMP '2026-11-01 00:00:00') AND (local_ts <= TIMESTAMP '2026-11-08 00:00:00'))
'2026-11-03' BETWEEN event_day AND event_day | (DATE '2026-11-03' >= event_day) AND (DATE '2026-11-03' <= event_day)
instant BETWEEN NULL AND '2026-11-08' | (instant >= NULL) AND (instant <= TIMESTAMPTZ '2026-11-07 19:00:00+00')
";

const RANGE_CONTAINMENT: &str = r#"
instant <@ tstzrange('2026-11-01', '2026-11-08') | (instant >= TIMESTAMPTZ '2026-10-31 19:00:00+00') AND (instant < TIMESTAMPTZ '2026-11-07 19:00:00+00')
tstzrange('2026-11-01', '2026-11-08', '(]') @> instant | (instant > TIMESTAMPTZ '2026-10-31 19:00:00+00') AND (instant <= TIMESTAMPTZ '2026-11-07 19:00:00+00')
instant <@ tstzrange(DATE '2026-11-01', NULL::timestamptz, '[]') | instant >= TIMESTAMPTZ '2026-10-31 19:00:00+00'
local_ts <@ tsrange(NULL, '2026-11-08 12:00', '()') | local_ts < TIMESTAMP '2026-11-08 12:00:00'
local_ts <@ tsrange(NULL, NULL) | local_ts >= TIMESTAMP '-infinity'
local_ts <@ tsrange('2026-11-01 10:00', '2026-11-01 10:00', '[]') | (local_ts >= TIMESTAMP '2026-11-01 10:00:00') AND (local_ts <= TIMESTAMP '2026-11-01 10:00:00')
local_ts <@ tsrange('2026-11-01 10:00', '2026-11-01 10:00', '(]') | local_ts < TIMESTAMP '-infinity'
event_day <@ daterange('2026-11-01', '2026-11-08', '[]') | (event_day >= DATE '2026-11-01') AND (event_day < DATE '2026-11-09')
event_day <@ daterange('2026-11-01', '2026-11-02', '()') | event_day < DATE '-infinity'
event_day <@ daterange('2026-11-01', '2026-11-01', '(]') | event_day < DATE '-infinity'
event_day <@ daterange('-infinity', 'infinity', '[]') | (event_day >= DATE '-infinity') AND (event_day <= DATE 'infinity')
event_day <@ daterange('-infinity', 'infinity', '()') | (event_day > DATE '-infinity') AND (event_day < DATE 'infinity')
instant <@ '[2026-11-01,2026-11-08)'::tstzrange | (instant >= TIMESTAMPTZ '2026-10-31 19:00:00+00') AND (instant < TIMESTAMPTZ '2026-11-07 19:00:00+00')
instant <@ CAST('("2026-11-01 10:00",]' AS tstzrange) | instant > TIMESTAMPTZ '2026-11-01 05:00:00+00'
event_day <@ daterange '[2026-11-01,2026-11-08]' | (event_day >= DATE '2026-11-01') AND (event_day < DATE '2026-11-09')
event_day <@ ' EMPTY '::daterange | event_day < DATE '-infinity'
local_ts <@ '(,)'::tsrange | local_ts >= TIMESTAMP '-infinity'
NOT (event_day <@ daterange('2026-11-01', NULL)) | NOT (event_day >= DATE '2026-11-01')
NULL <@ daterange('2026-11-01', '2026-11-08') | (NULL >= DATE '2026-11-01') AND (NULL < DATE '2026-11-08')
(event_day) <@ (daterange('2026-11-01', '2026-11-08')) | (event_day >= DATE '2026-11-01') AND (event_day < DATE '2026-11-08')
"#;

#[test]
fn where_conditions_lower_like_postgres() {
    let tables = [
        TYPED_LITERALS_AND_CASTS,
        UNTYPED_LITERALS_TAKE_THE_TEMPORAL_OPERAND_TYPE,
        CROSS_TYPE_COMPARISONS_FOLLOW_IMPLICIT_CASTS,
        BETWEEN_AND_NOT_BETWEEN,
        RANGE_CONTAINMENT,
    ];
    for table in tables {
        assert_where_rows(TEMPORAL, "SELECT id FROM events", table);
    }
}

/// Each `condition | literal | type | message` row: `SELECT id FROM events WHERE {condition}`
/// rejects `literal` as an invalid input of `type` with the message that Postgres gives.
const INVALID_TEMPORAL_LITERALS: &str = r#"
event_day = 'not a date' | 'not a date' | DATE | invalid input syntax for type date: "not a date"
local_ts < TIMESTAMP '2026-13-01' | '2026-13-01' | TIMESTAMP | date/time field value out of range: "2026-13-01"
instant = 'nope'::timestamptz | 'nope' | TIMESTAMPTZ | invalid input syntax for type timestamp with time zone: "nope"
event_day BETWEEN 'x' AND '2026-11-01' | 'x' | DATE | invalid input syntax for type date: "x"
instant <@ tstzrange('2026-11-01', 'later') | 'later' | TIMESTAMPTZ | invalid input syntax for type timestamp with time zone: "later"
event_day = 'today' | 'today' | DATE | date input "today" depends on the current time, which sqlws does not model
instant <@ '(2026-11-01, ]'::tstzrange | '(2026-11-01, ]' | TIMESTAMPTZ | invalid input syntax for type timestamp with time zone: " "
local_ts = DATE '294277-01-01'::timestamp | '294277-01-01' | TIMESTAMP | timestamp out of range: "294277-01-01"
NULL::date = 'garbage' | 'garbage' | DATE | invalid input syntax for type date: "garbage"
NULL::timestamp(3) < 'not a time' | 'not a time' | TIMESTAMP | invalid input syntax for type timestamp: "not a time"
NULL::date BETWEEN '2026-11-01' AND 'bogus' | 'bogus' | DATE | invalid input syntax for type date: "bogus"
"#;

#[test]
fn invalid_temporal_literals_report_postgres_messages_and_the_literal_span() {
    for [condition, literal, ty, message] in rows(INVALID_TEMPORAL_LITERALS) {
        let sql = format!("SELECT id FROM events WHERE {condition}");
        let err = lower_err(TEMPORAL, &sql);
        let FrontendError::InvalidTemporalLiteral { source, .. } = &err else {
            panic!("expected InvalidTemporalLiteral for `{sql}`, got {err:?}");
        };
        let source_ty = match source {
            TemporalError::InvalidSyntax { ty, .. }
            | TemporalError::FieldOutOfRange { ty, .. }
            | TemporalError::TimeZoneDisplacementOutOfRange { ty, .. }
            | TemporalError::OutOfRange { ty, .. }
            | TemporalError::ClockDependent { ty, .. } => ty,
            TemporalError::NamedTimeZone { .. } => panic!("unexpected {source:?}"),
        };
        assert_eq!(source_ty.to_string(), ty, "`{sql}`");
        assert_eq!(err.to_string(), message, "`{sql}`");
        assert_eq!(span_text(&sql, &err), literal, "`{sql}`");
    }
}

/// Each `condition | span | message` row: `SELECT id FROM events WHERE {condition}` is rejected
/// with the range error `message` that Postgres gives, spanning `span`. As in Postgres, an untyped
/// string on the left of `<@` resolves as a range literal.
const RANGE_ERRORS: &str = r#"
instant <@ tstzrange('2026-11-08', '2026-11-01') | tstzrange('2026-11-08', '2026-11-01') | range lower bound must be less than or equal to range upper bound
event_day <@ '[2026-11-01,2026-11-08'::daterange | '[2026-11-01,2026-11-08' | malformed range literal: "[2026-11-01,2026-11-08": Unexpected end of input.
event_day <@ daterange('2026-11-01', NULL, '[x') | '[x' | invalid range bound flags "[x": valid values are "[]", "[)", "(]", and "()"
event_day <@ daterange('2026-11-01', NULL, NULL) | NULL | range constructor flags argument must not be null
event_day <@ tstzrange('2026-11-01', NULL) | event_day | operator does not exist: DATE <@ tstzrange (its elements are TIMESTAMPTZ)
event_day <@ daterange(TIMESTAMP '2026-11-01', NULL) | '2026-11-01' | daterange bounds must be DATE, found TIMESTAMP
'2026-11-03' <@ daterange('2026-11-01', NULL) | '2026-11-03' | malformed range literal: "2026-11-03": Missing left parenthesis or bracket.
"#;

#[test]
fn range_errors_report_postgres_messages_and_spans() {
    for [condition, spanned, message] in rows(RANGE_ERRORS) {
        let sql = format!("SELECT id FROM events WHERE {condition}");
        let err = lower_err(TEMPORAL, &sql);
        assert!(matches!(err, FrontendError::InvalidRange { .. }), "`{sql}`: {err:?}");
        assert_eq!(err.to_string(), message, "`{sql}`");
        assert_eq!(span_text(&sql, &err), spanned, "`{sql}`");
    }
}

const UNSUPPORTED_TEMPORAL_CONSTRUCTS: &str = "
event_day::timestamp > TIMESTAMP '2026-11-01' | event_day
local_ts::timestamp(3) > TIMESTAMP '2026-11-01' | local_ts
instant <@ tstzrange(instant, NULL) | instant
instant <@ tstzrange('2026-11-01') | tstzrange('2026-11-01')
instant <@ instant | instant
event_day = 5::date | 5
(id + 1)::date IS NULL | id + 1
event_day = TRY_CAST('2026-11-01' AS date) | '2026-11-01'
'[2026-11-01,)'::daterange IS NULL | '[2026-11-01,)'
event_day = '10:00'::time | '10:00'
daterange(NULL, NULL) @> '[2026-11-01,)'::daterange | daterange(NULL, NULL) @> '[2026-11-01,)'
daterange('2026-11-01', NULL) @> '[2026-11-03,)' | '[2026-11-03,)'
";

#[test]
fn unsupported_temporal_constructs_report_spans() {
    for [condition, spanned] in rows(UNSUPPORTED_TEMPORAL_CONSTRUCTS) {
        let sql = format!("SELECT id FROM events WHERE {condition}");
        assert_unsupported_span(TEMPORAL, &sql, spanned);
    }
}

const CLOCK_FUNCTIONS: &str = "
SELECT id FROM events WHERE seen_at >= now() | now | now
SELECT id FROM events WHERE seen_at < CURRENT_TIMESTAMP | CURRENT_TIMESTAMP | current_timestamp
SELECT id FROM events WHERE event_day = current_date | current_date | current_date
SELECT id FROM events WHERE seen_at > pg_catalog.now() | pg_catalog.now | now
SELECT clock_timestamp() AS checked_at FROM events | clock_timestamp | clock_timestamp
";

#[test]
fn clock_functions_are_rejected_as_depending_on_the_current_time() {
    for [sql, spanned, name] in rows(CLOCK_FUNCTIONS) {
        let construct = format!("`{name}`, which depends on the current time");
        assert_unsupported(sql, &lower_err(TEMPORAL, sql), &construct, spanned);
    }
}

#[test]
fn between_symmetric_is_not_parsed_by_sqlparser() {
    let err = lower_err(TEMPORAL, "SELECT id FROM events WHERE id BETWEEN SYMMETRIC 10 AND 1");
    assert!(matches!(err, FrontendError::SqlParse { .. }), "{err:?}");
}
