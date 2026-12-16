//! Lowering of temporal literals, casts and ranges, and of typed NULL casts to every type.

use sqlws_frontend::{CastType, FrontendError, TemporalError};
use sqlws_ir::SqlType;

use crate::common::{
    assert_error_rows, assert_outcome, assert_plan_report, assert_unsupported,
    assert_unsupported_rows, assert_where_rows, ir_source, lower_err, lower_ok, rows, span_text,
};

const TEMPORAL: &str = "
[session]
time_zone = \"+05:00\"
events(id int not null, label text, flag bool, event_day date, local_ts timestamp, instant timestamptz)
shifts(event_id int not null, starts_on date not null, starts_at timestamptz)
";

const UTC_PRICES: &str = "int_binance_token_prices(token text not null, \
                          open_time timestamptz not null, close_time timestamptz not null, \
                          open text, high text, low text, close text)";

const MOTIVATING_QUERY: &str = "SELECT token, open_time, close_time, open, high, low, close \
                                FROM int_binance_token_prices \
                                WHERE token = 'BTC' \
                                AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')";

const MOTIVATING_PLAN: &str = "
  Project [token AS token, open_time AS open_time, close_time AS close_time, open AS open, high AS high, low AS low, close AS close]
    Filter [(token = 'BTC') AND ((open_time >= TIMESTAMPTZ '2026-11-01 00:00:00+00') AND (open_time < TIMESTAMPTZ '2026-11-08 00:00:00+00'))]
      Scan public.int_binance_token_prices
  columns: token text not null, open_time timestamptz not null, close_time timestamptz not null, open text, high text, low text, close text
";

const TEMPORAL_PLANS: &str = "
## temporal select lists
SELECT e.id, s.starts_on >= '2026-11-01' AS upcoming, e.instant < '2026-11-01 12:00' AS before_noon FROM events e
INNER JOIN shifts s ON e.id = s.event_id AND s.starts_at > '2026-11-01' WHERE e.local_ts BETWEEN '2026-11-01' AND '2026-11-02'
  Project [e.id AS id, s.starts_on >= DATE '2026-11-01' AS upcoming, e.instant < TIMESTAMPTZ '2026-11-01 07:00:00+00' AS before_noon]
    Filter [(e.local_ts >= TIMESTAMP '2026-11-01 00:00:00') AND (e.local_ts <= TIMESTAMP '2026-11-02 00:00:00')]
      Join [INNER ON (e.id = s.event_id) AND (s.starts_at > TIMESTAMPTZ '2026-10-31 19:00:00+00')]
        Scan public.events AS e
        Scan public.shifts AS s
  columns: id int not null, upcoming bool not null, before_noon bool
SELECT starts_on, starts_on < '2026-11-01' AS early, COUNT(*) AS shifts FROM shifts GROUP BY starts_on
  Project [starts_on AS starts_on, starts_on < DATE '2026-11-01' AS early, shifts AS shifts]
    Aggregate [group_by: starts_on; aggs: COUNT(*) AS shifts]
      Scan public.shifts
  columns: starts_on date not null, early bool not null, shifts int not null
SELECT id, instant <@ tstzrange('2026-11-01', NULL) AS since_november FROM events
  Project [id AS id, instant >= TIMESTAMPTZ '2026-10-31 19:00:00+00' AS since_november]
    Scan public.events
  columns: id int not null, since_november bool
SELECT DATE '2026-11-01' AS d, '2026-11-01 10:00'::timestamp AS ts, CAST('2026-11-01' AS timestamptz) AS tz, '2026-11-01' AS untyped FROM events
  Project [DATE '2026-11-01' AS d, TIMESTAMP '2026-11-01 10:00:00' AS ts, TIMESTAMPTZ '2026-10-31 19:00:00+00' AS tz, '2026-11-01' AS untyped]
    Scan public.events
  columns: d date not null, ts timestamp not null, tz timestamptz not null, untyped text not null
## typed NULL select lists
SELECT NULL::date AS d, CAST(NULL AS timestamp(3)) AS ts, NULL::timestamptz AS tz, NULL::int AS i, NULL::bigint AS b,
NULL::bool AS f, NULL::text AS t, NULL::varchar(5) AS v, NULL AS u, NULL::date::timestamptz AS nested,
NULL::text::date AS from_text, NULL::date = '2026-11-01' AS compared FROM events
  Project [NULL::DATE AS d, NULL::TIMESTAMP AS ts, NULL::TIMESTAMPTZ AS tz, NULL::INT AS i, NULL::INT AS b, NULL::BOOL AS f, NULL::TEXT AS t, NULL::TEXT AS v, NULL AS u, NULL::TIMESTAMPTZ AS nested, NULL::DATE AS from_text, NULL::DATE = DATE '2026-11-01' AS compared]
    Scan public.events
  columns: d date, ts timestamp, tz timestamptz, i int, b int, f bool, t text, v text, u text, nested timestamptz, from_text date, compared bool
SELECT event_day, NULL::date AS no_day, COUNT(*) AS n FROM events GROUP BY event_day
  Project [event_day AS event_day, NULL::DATE AS no_day, n AS n]
    Aggregate [group_by: event_day; aggs: COUNT(*) AS n]
      Scan public.events
  columns: event_day date, no_day date, n int not null
SELECT NULL::int2 AS a, NULL::int4 AS b, NULL::int8 AS c, NULL::int AS d, NULL::bool AS e, NULL::character varying AS f,
NULL::character varying(3) AS g, NULL::timestamp without time zone AS h, NULL::timestamp with time zone AS i, NULL::timestamptz(0) AS j,
NULL::timestamp(7) AS k, CAST(NULL AS varchar(10485760)) AS l, NULL::numeric AS m, NULL::decimal AS n, NULL::dec(3) AS o, NULL::numeric(5,2) AS p FROM events
  Project [NULL::INT AS a, NULL::INT AS b, NULL::INT AS c, NULL::INT AS d, NULL::BOOL AS e, NULL::TEXT AS f, NULL::TEXT AS g, NULL::TIMESTAMP AS h, NULL::TIMESTAMPTZ AS i, NULL::TIMESTAMPTZ AS j, NULL::TIMESTAMP AS k, NULL::TEXT AS l, NULL::NUMERIC AS m, NULL::NUMERIC AS n, NULL::NUMERIC AS o, NULL::NUMERIC AS p]
    Scan public.events
  columns: a int, b int, c int, d int, e bool, f text, g text, h timestamp, i timestamptz, j timestamptz, k timestamp, l text, m numeric, n numeric, o numeric, p numeric
";

#[test]
fn temporal_and_typed_null_select_lists_lower_to_their_plans() {
    assert_plan_report(UTC_PRICES, &format!("{MOTIVATING_QUERY}{MOTIVATING_PLAN}"));
    assert_plan_report(TEMPORAL, TEMPORAL_PLANS);
}

#[test]
fn explicit_offsets_ignore_the_session_zone() {
    let schema_in_session_zone = format!("[session]\ntime_zone = \"+05:00\"\n{UTC_PRICES}");
    let in_session_zone = lower_ok(&schema_in_session_zone, MOTIVATING_QUERY);
    assert_eq!(in_session_zone.plan, lower_ok(UTC_PRICES, MOTIVATING_QUERY).plan);
}

/// Every `## heading` section holds `condition | predicate` rows: the WHERE `condition` of
/// `SELECT id FROM events` lowers to the filter `predicate`.
const WHERE_CONDITIONS: &str = r#"
## typed_literals_and_casts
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
## untyped_literals_take_the_temporal_operand_type
event_day = '2026-11-01' | event_day = DATE '2026-11-01'
'2026-11-01' <> event_day | DATE '2026-11-01' != event_day
local_ts < '2026-11-01 10:00' | local_ts < TIMESTAMP '2026-11-01 10:00:00'
'2026-11-01 10:00' >= instant | TIMESTAMPTZ '2026-11-01 05:00:00+00' >= instant
(event_day) > ('2026-11-01') | event_day > DATE '2026-11-01'
events.instant <= '2026-11-01 10:00+00' | events.instant <= TIMESTAMPTZ '2026-11-01 10:00:00+00'
'2026-11-01' = DATE '2026-11-01' | DATE '2026-11-01' = DATE '2026-11-01'
## cross_type_comparisons_follow_implicit_casts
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
## between_and_not_between
id BETWEEN 1 AND 10 | (id >= 1) AND (id <= 10)
id NOT BETWEEN 1 AND 10 | NOT ((id >= 1) AND (id <= 10))
event_day BETWEEN '2026-11-01' AND TIMESTAMP '2026-11-08 12:00' | (event_day >= DATE '2026-11-01') AND (event_day <= DATE '2026-11-08')
local_ts NOT BETWEEN DATE '2026-11-01' AND '2026-11-08' | NOT ((local_ts >= TIMESTAMP '2026-11-01 00:00:00') AND (local_ts <= TIMESTAMP '2026-11-08 00:00:00'))
'2026-11-03' BETWEEN event_day AND event_day | (DATE '2026-11-03' >= event_day) AND (DATE '2026-11-03' <= event_day)
instant BETWEEN NULL AND '2026-11-08' | (instant >= NULL) AND (instant <= TIMESTAMPTZ '2026-11-07 19:00:00+00')
## range_containment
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
## typed_null_casts_to_every_modeled_type
event_day = NULL::date | event_day = NULL::DATE
instant = CAST(NULL AS timestamptz) | instant = NULL::TIMESTAMPTZ
local_ts = NULL::timestamp(3) | local_ts = NULL::TIMESTAMP
local_ts = NULL::timestamp without time zone | local_ts = NULL::TIMESTAMP
instant = NULL::timestamp with time zone | instant = NULL::TIMESTAMPTZ
instant = CAST(NULL AS timestamp(0) with time zone) | instant = NULL::TIMESTAMPTZ
id = NULL::smallint AND id = NULL::int2 | (id = NULL::INT) AND (id = NULL::INT)
id = NULL::integer AND id = NULL::int AND id = NULL::int4 | ((id = NULL::INT) AND (id = NULL::INT)) AND (id = NULL::INT)
id = NULL::bigint AND id = NULL::int8 | (id = NULL::INT) AND (id = NULL::INT)
flag = NULL::boolean AND flag = NULL::bool | (flag = NULL::BOOL) AND (flag = NULL::BOOL)
label = NULL::text | label = NULL::TEXT
label = NULL::varchar AND label = NULL::varchar(5) | (label = NULL::TEXT) AND (label = NULL::TEXT)
label = NULL::character varying AND label = CAST(NULL AS character varying(3)) | (label = NULL::TEXT) AND (label = NULL::TEXT)
event_day = (NULL)::date | event_day = NULL::DATE
NULL::bool | NULL::BOOL
NOT NULL::boolean | NOT NULL::BOOL
NULL::date IS NULL | NULL::DATE IS NULL
(id + NULL::int) IS NULL | (id + NULL::INT) IS NULL
## nested_typed_null_casts
instant = NULL::date::timestamptz | instant = NULL::TIMESTAMPTZ
event_day = (NULL::timestamptz)::date | event_day = NULL::DATE
local_ts = CAST(CAST(NULL AS date) AS timestamp(0)) | local_ts = NULL::TIMESTAMP
event_day = NULL::text::date | event_day = NULL::DATE
label = NULL::date::text | label = NULL::TEXT
flag = NULL::varchar(3)::boolean | flag = NULL::BOOL
id = NULL::text::bigint | id = NULL::INT
label = NULL::int::varchar(2) | label = NULL::TEXT
id = NULL::boolean::integer::bigint | id = NULL::INT
id = NULL::smallint::int8 | id = NULL::INT
flag = NULL::bool::text::bool | flag = NULL::BOOL
instant = NULL::date::timestamp(3)::text::timestamptz | instant = NULL::TIMESTAMPTZ
## typed_null_beside_untyped_literals_and_other_temporal_operands
NULL::date = '2026-11-01' | NULL::DATE = DATE '2026-11-01'
'2026-11-01' <> NULL::date | DATE '2026-11-01' != NULL::DATE
NULL::timestamptz >= '2026-11-01 10:00' | NULL::TIMESTAMPTZ >= TIMESTAMPTZ '2026-11-01 05:00:00+00'
NULL::timestamp(3) < '2026-11-01 10:00:00.5' | NULL::TIMESTAMP < TIMESTAMP '2026-11-01 10:00:00.5'
NULL::text = 'x' | NULL::TEXT = 'x'
NULL::varchar(3) = 'abcdef' | NULL::TEXT = 'abcdef'
event_day < NULL::timestamp | event_day < NULL::DATE
NULL::date < instant | NULL::TIMESTAMPTZ < instant
local_ts = NULL::timestamptz | local_ts = NULL::TIMESTAMP
NULL::date < TIMESTAMP '2026-11-01 12:00' | NULL::TIMESTAMP < TIMESTAMP '2026-11-01 12:00:00'
TIMESTAMPTZ '2026-11-01 00:00+00' = NULL::date | TIMESTAMPTZ '2026-11-01 00:00:00+00' = NULL::TIMESTAMPTZ
NULL::timestamptz <> NULL::date | NULL::DATE != NULL::DATE
id = NULL::bigint AND NULL::smallint < id | (id = NULL::INT) AND (NULL::INT < id)
label = NULL::varchar(2) | label = NULL::TEXT
## typed_null_between_bounds
event_day BETWEEN NULL::date AND '2026-11-08' | (event_day >= NULL::DATE) AND (event_day <= DATE '2026-11-08')
NULL::date BETWEEN '2026-11-01' AND '2026-11-08' | (NULL::DATE >= DATE '2026-11-01') AND (NULL::DATE <= DATE '2026-11-08')
instant BETWEEN NULL::date AND '2026-11-08' | (instant >= NULL::TIMESTAMPTZ) AND (instant <= TIMESTAMPTZ '2026-11-07 19:00:00+00')
local_ts NOT BETWEEN NULL::timestamptz AND DATE '2026-11-08' | NOT ((local_ts >= NULL::TIMESTAMP) AND (local_ts <= TIMESTAMP '2026-11-08 00:00:00'))
'2026-11-03' BETWEEN NULL::date AND event_day | (DATE '2026-11-03' >= NULL::DATE) AND (DATE '2026-11-03' <= event_day)
id BETWEEN NULL::bigint AND 5 | (id >= NULL::INT) AND (id <= 5)
## typed_null_range_bounds_and_elements
event_day <@ daterange(NULL::date, '2026-11-08') | event_day < DATE '2026-11-08'
event_day <@ daterange(NULL::date, NULL::date) | event_day >= DATE '-infinity'
instant <@ tstzrange(NULL::date, '2026-11-08') | instant < TIMESTAMPTZ '2026-11-07 19:00:00+00'
instant <@ tstzrange('2026-11-01', NULL::timestamp, '[]') | instant >= TIMESTAMPTZ '2026-10-31 19:00:00+00'
local_ts <@ tsrange(NULL::date, NULL) | local_ts >= TIMESTAMP '-infinity'
NULL::date <@ daterange('2026-11-01', '2026-11-08') | (NULL::DATE >= DATE '2026-11-01') AND (NULL::DATE < DATE '2026-11-08')
tsrange(NULL, NULL) @> NULL::timestamp | NULL::TIMESTAMP >= TIMESTAMP '-infinity'
"#;

#[test]
fn where_conditions_lower_like_postgres() {
    assert_where_rows(TEMPORAL, "SELECT id FROM events", WHERE_CONDITIONS);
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

/// Every `## heading` section holds `condition | span | message` rows: `SELECT id FROM events WHERE
/// {condition}` fails with the Postgres range error `message`, spanning `span`.
const RANGE_ERRORS: &str = r#"
## range_literals_and_constructors
instant <@ tstzrange('2026-11-08', '2026-11-01') | tstzrange('2026-11-08', '2026-11-01') | range lower bound must be less than or equal to range upper bound
event_day <@ '[2026-11-01,2026-11-08'::daterange | '[2026-11-01,2026-11-08' | malformed range literal: "[2026-11-01,2026-11-08": Unexpected end of input.
event_day <@ daterange('2026-11-01', NULL, '[x') | '[x' | invalid range bound flags "[x": valid values are "[]", "[)", "(]", and "()"
event_day <@ daterange('2026-11-01', NULL, NULL) | NULL | range constructor flags argument must not be null
event_day <@ tstzrange('2026-11-01', NULL) | event_day | operator does not exist: DATE <@ tstzrange (its elements are TIMESTAMPTZ)
event_day <@ daterange(TIMESTAMP '2026-11-01', NULL) | '2026-11-01' | daterange bounds must be DATE, found TIMESTAMP
## untyped_range_elements_resolve_as_ranges_like_postgres
'2026-11-03' <@ daterange('2026-11-01', NULL) | '2026-11-03' | malformed range literal: "2026-11-03": Missing left parenthesis or bracket.
## typed_null_range_arguments_follow_postgres_function_resolution
event_day <@ daterange(NULL::timestamp, NULL) | NULL | daterange bounds must be DATE, found TIMESTAMP
local_ts <@ tsrange(NULL::timestamptz, NULL) | NULL | tsrange bounds must be TIMESTAMP, found TIMESTAMPTZ
event_day <@ daterange(NULL::int, NULL) | NULL | daterange bounds must be DATE, found INT
event_day <@ daterange(NULL::text, NULL) | NULL | daterange bounds must be DATE, found TEXT
event_day <@ daterange('2026-11-01', NULL::bool) | NULL | daterange bounds must be DATE, found BOOL
event_day <@ daterange('2026-11-01', NULL, NULL::text) | NULL | range constructor flags argument must not be null
event_day <@ daterange('2026-11-01', NULL, NULL::varchar) | NULL | range constructor flags argument must not be null
NULL::timestamp <@ daterange('2026-11-01', '2026-11-08') | NULL | operator does not exist: TIMESTAMP <@ daterange (its elements are DATE)
NULL::date <@ tstzrange('2026-11-01', '2026-11-08') | NULL | operator does not exist: DATE <@ tstzrange (its elements are TIMESTAMPTZ)
NULL::int <@ daterange('2026-11-01', NULL) | NULL | operator does not exist: INT <@ daterange (its elements are DATE)
"#;

#[test]
fn range_errors_report_postgres_messages_and_spans() {
    let is_range_error = |err: &FrontendError| matches!(err, FrontendError::InvalidRange { .. });
    assert_error_rows(TEMPORAL, "SELECT id FROM events WHERE ", RANGE_ERRORS, is_range_error);
}

/// Each `sql | construct | span` row: lowering `sql` fails on the unsupported `construct`, spanning
/// `span`.
const UNSUPPORTED_CONSTRUCTS: &str = "
SELECT id FROM events WHERE event_day::timestamp > TIMESTAMP '2026-11-01' | cast of column `event_day` to TIMESTAMP | event_day
SELECT id FROM events WHERE local_ts::timestamp(3) > TIMESTAMP '2026-11-01' | cast of column `local_ts` to TIMESTAMP | local_ts
SELECT id FROM events WHERE instant <@ tstzrange(instant, NULL) | non-constant range bound | instant
SELECT id FROM events WHERE instant <@ tstzrange('2026-11-01') | tstzrange constructor with 1 arguments | tstzrange('2026-11-01')
SELECT id FROM events WHERE instant <@ instant | `<@`/`@>` without a constant daterange, tsrange or tstzrange | instant
SELECT id FROM events WHERE event_day = 5::date | cast of INT literal to DATE | 5
SELECT id FROM events WHERE (id + 1)::date IS NULL | cast of a non-constant expression to DATE | id + 1
SELECT id FROM events WHERE event_day = TRY_CAST('2026-11-01' AS date) | TRY_CAST/SAFE_CAST | '2026-11-01'
SELECT id FROM events WHERE '[2026-11-01,)'::daterange IS NULL | range value outside `<@`/`@>` | '[2026-11-01,)'
SELECT id FROM events WHERE event_day = '10:00'::time | cast to TIME | '10:00'
SELECT id FROM events WHERE daterange(NULL, NULL) @> '[2026-11-01,)'::daterange | range-to-range containment | daterange(NULL, NULL) @> '[2026-11-01,)'
SELECT id FROM events WHERE daterange('2026-11-01', NULL) @> '[2026-11-03,)' | range-to-range containment | '[2026-11-03,)'
SELECT id FROM events WHERE seen_at >= now() | `now`, which depends on the current time | now
SELECT id FROM events WHERE seen_at < CURRENT_TIMESTAMP | `current_timestamp`, which depends on the current time | CURRENT_TIMESTAMP
SELECT id FROM events WHERE event_day = current_date | `current_date`, which depends on the current time | current_date
SELECT id FROM events WHERE seen_at > pg_catalog.now() | `now`, which depends on the current time | pg_catalog.now
SELECT clock_timestamp() AS checked_at FROM events | `clock_timestamp`, which depends on the current time | clock_timestamp
SELECT NULL::int::bool AS f FROM events | cast of INT to BOOL (PostgreSQL casts only a 4-byte integer to boolean, and sqlws INT does not keep the width) | NULL
SELECT NULL::integer::boolean AS f FROM events | cast of INT to BOOL (PostgreSQL casts only a 4-byte integer to boolean, and sqlws INT does not keep the width) | NULL
SELECT NULL::real AS n FROM events | cast to REAL | NULL
SELECT NULL::double precision AS n FROM events | cast to DOUBLE PRECISION | NULL
SELECT NULL::char(3) AS c FROM events | cast to CHAR(3) | NULL
SELECT NULL::bpchar AS c FROM events | cast to bpchar | NULL
SELECT NULL::json AS j FROM events | cast to JSON | NULL
SELECT NULL::time AS t FROM events | cast to TIME | NULL
SELECT NULL::interval AS t FROM events | cast to INTERVAL | NULL
SELECT NULL::varchar(0) AS v FROM events | cast to VARCHAR(0) | NULL
SELECT NULL::varchar(10485761) AS v FROM events | cast to VARCHAR(10485761) | NULL
SELECT NULL::int4(5) AS v FROM events | cast to INT4(5) | NULL
SELECT NULL::text(5) AS v FROM events | cast to TEXT(5) | NULL
SELECT '5'::int AS n FROM events | cast of a string literal to INT | '5'
SELECT 5::bigint AS n FROM events | cast of INT literal to BIGINT | 5
SELECT TRUE::bool AS f FROM events | cast of BOOL literal to BOOL | TRUE
SELECT id::bigint AS n FROM events | cast of column `id` to BIGINT | id
SELECT label::text AS t FROM events | cast of column `label` to TEXT | label
SELECT (id + 1)::int AS n FROM events | cast of a non-constant expression to INT | id + 1
";

#[test]
fn unsupported_constructs_report_the_construct_and_span() {
    assert_unsupported_rows(TEMPORAL, UNSUPPORTED_CONSTRUCTS);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Postgres16 {
    Casts,
    CannotCast,
}

use Postgres16::{CannotCast as NO, Casts as OK};

/// Each cast type spelling and, for every target in the same order, the [`Postgres16`] verdict
/// on casting a typed NULL of that type to the target.
const POSTGRES_16_NULL_CASTS: [(&str, CastType, [Postgres16; 10]); 10] = [
    ("smallint", CastType::SmallInt, [OK, OK, OK, NO, OK, OK, NO, NO, NO, OK]),
    ("integer", CastType::Int, [OK, OK, OK, OK, OK, OK, NO, NO, NO, OK]),
    ("bigint", CastType::BigInt, [OK, OK, OK, NO, OK, OK, NO, NO, NO, OK]),
    ("boolean", CastType::Bool, [NO, OK, NO, OK, OK, OK, NO, NO, NO, NO]),
    ("text", CastType::Text, [OK, OK, OK, OK, OK, OK, OK, OK, OK, OK]),
    ("varchar(5)", CastType::Text, [OK, OK, OK, OK, OK, OK, OK, OK, OK, OK]),
    ("date", CastType::Date, [NO, NO, NO, NO, OK, OK, OK, OK, OK, NO]),
    ("timestamp", CastType::Timestamp, [NO, NO, NO, NO, OK, OK, OK, OK, OK, NO]),
    ("timestamptz", CastType::TimestampTz, [NO, NO, NO, NO, OK, OK, OK, OK, OK, NO]),
    ("numeric", CastType::Numeric, [OK, OK, OK, NO, OK, OK, NO, NO, NO, OK]),
];

const INT_TO_BOOL: &str = "cast of INT to BOOL (PostgreSQL casts only a 4-byte integer to boolean, \
                           and sqlws INT does not keep the width)";

fn assert_null_cast(source: (&str, CastType), target: (&str, CastType), postgres: Postgres16) {
    let ((source_name, source_type), (target_name, target_type)) = (source, target);
    let sql = format!("SELECT NULL::{source_name}::{target_name} AS v FROM events");
    let from = source_type.sql_type();
    if from == SqlType::Int && target_type == CastType::Bool {
        assert_unsupported(&sql, &lower_err(TEMPORAL, &sql), INT_TO_BOOL, "NULL");
        return;
    }
    match postgres {
        Postgres16::Casts => {
            let ty = target_type.sql_type().to_string().to_lowercase();
            assert_outcome(TEMPORAL, &sql, &format!("v {ty}"));
        }
        Postgres16::CannotCast => {
            let err = lower_err(TEMPORAL, &sql);
            let expected = FrontendError::InvalidCast { from, to: target_type, span: err.span() };
            assert_eq!(err, expected, "`{sql}`");
            assert_eq!(span_text(&sql, &err), "NULL", "`{sql}`");
        }
    }
}

#[test]
fn every_cast_pair_of_typed_null_follows_postgres_16() {
    let types = POSTGRES_16_NULL_CASTS.map(|(name, ty, _)| (name, ty));
    for (source, (_, _, row)) in types.into_iter().zip(POSTGRES_16_NULL_CASTS) {
        for (target, postgres) in types.into_iter().zip(row) {
            assert_null_cast(source, target, postgres);
        }
    }
}

/// Each `sql | span | message` row is rejected with the cast error `message` Postgres gives.
const INVALID_NULL_CASTS: &str = "
SELECT id FROM events WHERE event_day = NULL::int::date | NULL | cannot cast type INT to DATE
SELECT id FROM events WHERE id = CAST(CAST(NULL AS boolean) AS bigint) | NULL | cannot cast type BOOL to BIGINT
SELECT NULL::timestamptz::int2 AS n FROM events | NULL | cannot cast type TIMESTAMPTZ to SMALLINT
SELECT id FROM events WHERE (NULL::date)::boolean | NULL | cannot cast type DATE to BOOL
SELECT id FROM events WHERE instant = NULL::bool::timestamptz | NULL | cannot cast type BOOL to TIMESTAMPTZ
SELECT NULL::bool::numeric AS n FROM events | NULL | cannot cast type BOOL to NUMERIC
SELECT NULL::date::numeric(5,2) AS n FROM events | NULL | cannot cast type DATE to NUMERIC
SELECT NULL::numeric::boolean AS f FROM events | NULL | cannot cast type NUMERIC to BOOL
";

#[test]
fn invalid_casts_of_typed_null_report_postgres_errors_and_spans() {
    let is_cast_error = |err: &FrontendError| matches!(err, FrontendError::InvalidCast { .. });
    assert_error_rows(TEMPORAL, "", INVALID_NULL_CASTS, is_cast_error);
}

/// Each `sql | message` row fails with the IR error `message`, spanning its SELECT.
const TYPE_MISMATCHES: &str = "
SELECT id FROM events WHERE NULL::int = label | type mismatch in equality comparison: expected INT, found TEXT
SELECT id FROM events WHERE label = NULL::date | type mismatch in equality comparison: expected TEXT, found DATE
SELECT id FROM events WHERE NULL::text = event_day | type mismatch in equality comparison: expected TEXT, found DATE
SELECT id FROM events WHERE id = NULL::bool | type mismatch in equality comparison: expected INT, found BOOL
SELECT id FROM events WHERE id BETWEEN NULL::date AND 5 | type mismatch in ordering comparison: expected INT, found DATE
SELECT id FROM events WHERE NULL::int | predicate must have type BOOL, found INT
SELECT NULL::int = label AS same FROM events | type mismatch in equality comparison: expected INT, found TEXT
SELECT id FROM events WHERE event_day < local_ts | type mismatch in ordering comparison: expected DATE, found TIMESTAMP
";

#[test]
fn type_mismatches_are_ir_errors_spanning_the_select() {
    for [sql, message] in rows(TYPE_MISMATCHES) {
        let err = lower_err(TEMPORAL, sql);
        assert_eq!(ir_source(&err).to_string(), message, "`{sql}`");
        let spanned = span_text(sql, &err);
        assert!(spanned.starts_with("SELECT ") && sql.starts_with(spanned), "`{sql}`: {spanned}");
    }
}

#[test]
fn between_symmetric_is_not_parsed_by_sqlparser() {
    let err = lower_err(TEMPORAL, "SELECT id FROM events WHERE id BETWEEN SYMMETRIC 10 AND 1");
    assert!(matches!(err, FrontendError::SqlParse { .. }), "{err:?}");
}
