use sqlws_frontend::{CastType, FrontendError, TemporalError, prepare_query};
use sqlws_ir::{SqlType, validate_plan};

use crate::common::{
    assert_error_rows, assert_outcome, assert_outcomes, assert_plan_report, assert_unsupported,
    assert_unsupported_rows, assert_where_rows, ir_source, lower_err, lower_ok, parse_schema, rows,
    span_text,
};

const SCHEMA: &str = r#"
axioms = [
  { kind = "unique", table = "accounts", columns = ["id"] },
  { kind = "foreign_key", child_table = "sessions", child_column = "account_id", parent_table = "accounts", parent_column = "id" },
]
[session]
time_zone = "+05:00"
events(id int not null, label text, flag bool, event_day date, local_ts timestamp, instant timestamptz)
shifts(event_id int not null, starts_on date not null, starts_at timestamptz)
ledger(id int not null, amount numeric(10,2), fee numeric, label text, flag bool, posted_on date)
accounts(id opaque not null, other_id opaque, label text, v int)
sessions(session_id int not null, account_id opaque)
"#;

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

const PLANS: &str = "
## temporal_select_lists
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
## computed_times_in_select_lists_joins_and_aggregates
SELECT id, instant + INTERVAL '1 day' > '2026-11-08' AS late, TIMESTAMPTZ '2026-11-08 00:00+00' + INTERVAL '1 hour' AS due,
date_trunc('day', TIMESTAMP '2026-11-08 10:00') FROM events
  Project [id AS id, instant > TIMESTAMPTZ '2026-11-06 19:00:00+00' AS late, TIMESTAMPTZ '2026-11-08 01:00:00+00' AS due, TIMESTAMP '2026-11-08 00:00:00' AS date_trunc]
    Scan public.events
  columns: id int not null, late bool, due timestamptz not null, date_trunc timestamp not null
SELECT event_day, event_day + INTERVAL '1 day' > '2026-11-08' AS late, MAX(instant) + INTERVAL '1 day' > '2026-11-08' AS ended FROM events GROUP BY event_day
  Project [event_day AS event_day, event_day >= DATE '2026-11-08' AS late, __agg_0 > TIMESTAMPTZ '2026-11-06 19:00:00+00' AS ended]
    Aggregate [group_by: event_day; aggs: MAX(instant) AS __agg_0]
      Scan public.events
  columns: event_day date, late bool, ended bool
SELECT e.id FROM events e JOIN shifts s ON e.id = s.event_id AND s.starts_at + INTERVAL '1 day' > '2026-11-08'
  Project [e.id AS id]
    Join [INNER ON (e.id = s.event_id) AND (s.starts_at > TIMESTAMPTZ '2026-11-06 19:00:00+00')]
      Scan public.events AS e
      Scan public.shifts AS s
  columns: id int not null
## computed_times_as_values
SELECT event_day::timestamp AS midnight, instant::date AS day, instant + INTERVAL '1 hour' AS due, date_trunc('microsecond', instant) AS same FROM events
  Project [CAST(event_day AS TIMESTAMP) AS midnight, CAST((instant + INTERVAL '18000000000 microseconds') AS DATE) AS day, instant + INTERVAL '3600000000 microseconds' AS due, instant AS same]
    Scan public.events
  columns: midnight timestamp, day date, due timestamptz, same timestamptz
SELECT event_day + INTERVAL '1 month' AS next, date_trunc('month', local_ts) AS month, date_trunc('week', local_ts) AS week, date_bin('15 minutes', local_ts, TIMESTAMP '2026-01-01 00:05') AS bin FROM events
  Project [(CAST(event_day AS TIMESTAMP)) + INTERVAL '1 months' AS next, date_trunc('month', local_ts) AS month, date_bin(INTERVAL '604800000000 microseconds', local_ts, TIMESTAMP '2000-01-03 00:00:00') AS week, date_bin(INTERVAL '900000000 microseconds', local_ts, TIMESTAMP '2026-01-01 00:05:00') AS bin]
    Scan public.events
  columns: next timestamp, month timestamp, week timestamp, bin timestamp
SELECT date_trunc('day', instant) AS day, date_trunc('hour', starts_at) = starts_at AS on_the_hour FROM events e JOIN shifts s ON e.id = s.event_id
  Project [(date_bin(INTERVAL '86400000000 microseconds', (instant + INTERVAL '18000000000 microseconds'), TIMESTAMP '2000-01-01 00:00:00')) + INTERVAL '-18000000000 microseconds' AS day, (date_bin(INTERVAL '3600000000 microseconds', starts_at, TIMESTAMP '2000-01-01 00:00:00')) = starts_at AS on_the_hour]
    Join [INNER ON e.id = s.event_id]
      Scan public.events AS e
      Scan public.shifts AS s
  columns: day timestamptz, on_the_hour bool
SELECT EXTRACT(epoch FROM instant) AS seconds, EXTRACT(hour FROM instant) AS hour, EXTRACT(dow FROM starts_on) AS weekday, EXTRACT(year FROM DATE '2026-11-08') AS year, EXTRACT(year FROM NULL::date) AS none FROM events e JOIN shifts s ON e.id = s.event_id
  Project [EXTRACT(epoch FROM instant) AS seconds, EXTRACT(hour FROM (instant + INTERVAL '18000000000 microseconds')) AS hour, EXTRACT(dow FROM starts_on) AS weekday, NUMERIC '2026' AS year, NULL::NUMERIC AS none]
    Join [INNER ON e.id = s.event_id]
      Scan public.events AS e
      Scan public.shifts AS s
  columns: seconds numeric, hour numeric, weekday numeric, year numeric not null, none numeric
SELECT starts_on, starts_on + INTERVAL '1 day' AS next, MAX(starts_at) + INTERVAL '1 hour' AS last FROM shifts GROUP BY starts_on
  Project [starts_on AS starts_on, (CAST(starts_on AS TIMESTAMP)) + INTERVAL '86400000000 microseconds' AS next, __agg_0 + INTERVAL '3600000000 microseconds' AS last]
    Aggregate [group_by: starts_on; aggs: MAX(starts_at) AS __agg_0]
      Scan public.shifts
  columns: starts_on date not null, next timestamp not null, last timestamptz
WITH hours AS (SELECT date_trunc('hour', instant) AS hour FROM events) SELECT hour, COUNT(*) AS n FROM hours GROUP BY hour
  Project [hour AS hour, n AS n]
    Aggregate [group_by: hour; aggs: COUNT(*) AS n]
      Rename AS hours
        Project [date_bin(INTERVAL '3600000000 microseconds', instant, TIMESTAMP '2000-01-01 00:00:00') AS hour]
          Scan public.events
  columns: hour timestamptz, n int not null
## computed_times_in_grouping_keys_and_aggregate_arguments
SELECT MAX(instant + INTERVAL '1 day') AS due, COUNT(date_trunc('day', instant)) AS n FROM events
  Project [due AS due, n AS n]
    Aggregate [aggs: MAX(__expr_0) AS due, COUNT(__expr_1) AS n]
      Project [((public.events.instant + INTERVAL '18000000000 microseconds') + INTERVAL '86400000000 microseconds') + INTERVAL '-18000000000 microseconds' AS __expr_0, (date_bin(INTERVAL '86400000000 microseconds', (public.events.instant + INTERVAL '18000000000 microseconds'), TIMESTAMP '2000-01-01 00:00:00')) + INTERVAL '-18000000000 microseconds' AS __expr_1]
        Scan public.events
  columns: due timestamptz, n int not null
SELECT date_trunc('day', instant) AS day, date_trunc('day', instant) + INTERVAL '1 day' AS next, COUNT(*) AS n FROM events
GROUP BY date_trunc('day', instant) HAVING date_trunc('day', instant) > '2026-11-08'
  Project [__expr_0 AS day, ((__expr_0 + INTERVAL '18000000000 microseconds') + INTERVAL '86400000000 microseconds') + INTERVAL '-18000000000 microseconds' AS next, n AS n]
    Filter [__expr_0 > TIMESTAMPTZ '2026-11-07 19:00:00+00']
      Aggregate [group_by: __expr_0; aggs: COUNT(*) AS n]
        Project [(date_bin(INTERVAL '86400000000 microseconds', (public.events.instant + INTERVAL '18000000000 microseconds'), TIMESTAMP '2000-01-01 00:00:00')) + INTERVAL '-18000000000 microseconds' AS __expr_0]
          Scan public.events
  columns: day timestamptz, next timestamptz, n int not null
## typed_null_select_lists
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
## numeric_arithmetic_and_sums
SELECT amount + fee AS a, id + amount AS b, -amount AS c, id + id AS d, 1.5 + 1 AS e, -1.5 AS f, id - 1 AS g, -(id + fee) AS h FROM ledger
  Project [amount + fee AS a, id + amount AS b, -amount AS c, id + id AS d, NUMERIC '1.5' + 1 AS e, NUMERIC '-1.5' AS f, id - 1 AS g, -(id + fee) AS h]
    Scan public.ledger
  columns: a numeric, b numeric, c numeric, d int not null, e numeric not null, f numeric not null, g int not null, h numeric
SELECT id * 2 AS a, 2 * id AS b, id * amount AS c, amount * fee AS d, id * id AS e, id + amount * fee AS f, (id + amount) * fee AS g, -id * 1.5 AS h, id * NULL AS i FROM ledger
  Project [id * 2 AS a, 2 * id AS b, id * amount AS c, amount * fee AS d, id * id AS e, id + (amount * fee) AS f, (id + amount) * fee AS g, (-id) * NUMERIC '1.5' AS h, id * NULL AS i]
    Scan public.ledger
  columns: a int not null, b int not null, c numeric, d numeric, e int not null, f numeric, g numeric, h numeric not null, i int
SELECT SUM(id) * 2 AS doubled, 1.5 * SUM(amount) AS scaled, COUNT(*) * -1 AS negated FROM ledger WHERE id * amount > 10
  Project [__agg_0 * 2 AS doubled, NUMERIC '1.5' * __agg_1 AS scaled, __agg_2 * (-1) AS negated]
    Aggregate [aggs: SUM(id) AS __agg_0, SUM(amount) AS __agg_1, COUNT(*) AS __agg_2]
      Filter [(id * amount) > 10]
        Scan public.ledger
  columns: doubled int, scaled numeric, negated int not null
SELECT id, SUM(amount) AS total, SUM(fee) AS fees, COUNT(fee) AS n FROM ledger GROUP BY id
  Project [id AS id, total AS total, fees AS fees, n AS n]
    Aggregate [group_by: id; aggs: SUM(amount) AS total, SUM(fee) AS fees, COUNT(fee) AS n]
      Scan public.ledger
  columns: id int not null, total numeric, fees numeric, n int not null
SELECT SUM(amount) AS total FROM ledger WHERE amount > '0'
  Project [total AS total]
    Aggregate [aggs: SUM(amount) AS total]
      Filter [amount > NUMERIC '0']
        Scan public.ledger
  columns: total numeric
## casts_of_columns_aggregates_and_group_keys
SELECT id::numeric AS n, (id + 1)::numeric AS m, id::bigint AS b, (amount + fee)::numeric AS s, flag::bool AS f FROM ledger
  Project [id + NUMERIC '0' AS n, (id + 1) + NUMERIC '0' AS m, id AS b, amount + fee AS s, flag AS f]
    Scan public.ledger
  columns: n numeric not null, m numeric not null, b int not null, s numeric, f bool
SELECT COUNT(*)::numeric AS n, COALESCE(SUM(id), 0)::int AS s, (SUM(amount) + 1)::numeric AS t FROM ledger
  Project [__agg_0 + NUMERIC '0' AS n, COALESCE(__agg_1, 0) AS s, __agg_2 + 1 AS t]
    Aggregate [aggs: COUNT(*) AS __agg_0, SUM(id) AS __agg_1, SUM(amount) AS __agg_2]
      Scan public.ledger
  columns: n numeric not null, s int not null, t numeric
SELECT id::numeric AS n, COUNT(fee)::bigint AS c FROM ledger GROUP BY id
  Project [id + NUMERIC '0' AS n, __agg_0 AS c]
    Aggregate [group_by: id; aggs: COUNT(fee) AS __agg_0]
      Scan public.ledger
  columns: n numeric not null, c int not null
SELECT fee::int AS n, (amount + fee)::numeric(12,2) AS s, id::numeric(5,2) AS i, amount::numeric(10,2) AS a FROM ledger
  Project [CAST(fee AS INT) AS n, CAST(amount + fee AS numeric(12,2)) AS s, CAST(id + NUMERIC '0' AS numeric(5,2)) AS i, amount AS a]
    Scan public.ledger
  columns: n int, s numeric, i numeric not null, a numeric
SELECT amount::int AS n, SUM(fee)::numeric(12,2) AS s, COALESCE(SUM(amount), 0)::bigint AS t, COUNT(*)::numeric(5,0) AS c FROM ledger GROUP BY amount
  Project [CAST(amount AS INT) AS n, CAST(__agg_0 AS numeric(12,2)) AS s, CAST(COALESCE(__agg_1, NUMERIC '0') AS INT) AS t, CAST(__agg_2 + NUMERIC '0' AS numeric(5,0)) AS c]
    Aggregate [group_by: amount; aggs: SUM(fee) AS __agg_0, SUM(amount) AS __agg_1, COUNT(*) AS __agg_2]
      Scan public.ledger
  columns: n int, s numeric, t int not null, c numeric not null
SELECT l.id FROM ledger l JOIN events e ON l.amount = e.id::numeric
  Project [l.id AS id]
    Join [INNER ON l.amount = (e.id + NUMERIC '0')]
      Scan public.ledger AS l
      Scan public.events AS e
  columns: id int not null
SELECT id FROM ledger l WHERE EXISTS (SELECT 1 FROM events e WHERE e.id::numeric > l.amount AND l.id::int = e.id)
  Project [id AS id]
    Join [SEMI ON ((__sqlws_inner.c0 + NUMERIC '0') > l.amount) AND (l.id = __sqlws_inner.c0)]
      Scan public.ledger AS l
      Rename AS __sqlws_inner
        Project [e.id AS c0, e.label AS c1, e.flag AS c2, e.event_day AS c3, e.local_ts AS c4, e.instant AS c5]
          Scan public.events AS e
  columns: id int not null
";

#[test]
fn select_lists_lower_to_their_plans() {
    assert_plan_report(SCHEMA, PLANS);
}

#[test]
fn explicit_offsets_ignore_the_session_zone() {
    let schema_in_session_zone = format!("[session]\ntime_zone = \"+05:00\"\n{UTC_PRICES}");
    for schema in [UTC_PRICES, &schema_in_session_zone] {
        assert_plan_report(schema, &format!("{MOTIVATING_QUERY}{MOTIVATING_PLAN}"));
    }
}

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
## constant_date_time_arithmetic_folds_to_a_literal
instant >= TIMESTAMPTZ '2026-11-08 00:00+00' - INTERVAL '7 days' | instant >= TIMESTAMPTZ '2026-11-01 00:00:00+00'
instant >= TIMESTAMPTZ '2026-11-08 00:00+00' - '7 days'::interval | instant >= TIMESTAMPTZ '2026-11-01 00:00:00+00'
instant < make_interval(hours => 1) + TIMESTAMPTZ '2026-11-08 00:00+00' | instant < TIMESTAMPTZ '2026-11-08 01:00:00+00'
local_ts = DATE '2026-01-31' + INTERVAL '1 month' | local_ts = TIMESTAMP '2026-02-28 00:00:00'
local_ts = TIMESTAMP '2026-11-08 00:00' + INTERVAL '90' MINUTE | local_ts = TIMESTAMP '2026-11-08 01:30:00'
instant = TIMESTAMPTZ '2026-11-08' + INTERVAL '1 day' + INTERVAL '1 hour' | instant = TIMESTAMPTZ '2026-11-08 20:00:00+00'
instant = date_trunc('day', TIMESTAMPTZ '2026-11-08 20:00+00') | instant = TIMESTAMPTZ '2026-11-08 19:00:00+00'
instant = date_trunc('day', TIMESTAMPTZ '2026-11-08 20:00+00', 'UTC') | instant = TIMESTAMPTZ '2026-11-08 00:00:00+00'
instant = date_trunc('week', DATE '2026-11-08') | instant = TIMESTAMPTZ '2026-11-01 19:00:00+00'
local_ts = date_bin('15 minutes', TIMESTAMP '2026-11-08 10:38', TIMESTAMP '2026-01-01') | local_ts = TIMESTAMP '2026-11-08 10:30:00'
instant = TIMESTAMPTZ '2026-11-08 00:00+00' + NULL::interval | instant = NULL::TIMESTAMPTZ
instant = TIMESTAMPTZ 'infinity' - INTERVAL '1 day' | instant = TIMESTAMPTZ 'infinity'
event_day = (TIMESTAMPTZ '2026-11-08 20:00+00' + INTERVAL '1 day')::date | event_day = DATE '2026-11-10'
instant <@ tstzrange(TIMESTAMPTZ '2026-11-08 00:00+00' - INTERVAL '7 days', NULL) | instant >= TIMESTAMPTZ '2026-11-01 00:00:00+00'
## shifted_columns_compare_with_a_constant
instant + INTERVAL '1 hour' >= '2026-11-08 05:00' | instant >= TIMESTAMPTZ '2026-11-07 23:00:00+00'
INTERVAL '1 day' + local_ts < TIMESTAMP '2026-11-08 00:00' | local_ts < TIMESTAMP '2026-11-07 00:00:00'
TIMESTAMP '2026-11-08 00:00' > local_ts - INTERVAL '1 day' | local_ts < TIMESTAMP '2026-11-09 00:00:00'
event_day + INTERVAL '12 hours' <= TIMESTAMP '2026-11-08 06:00' | event_day <= DATE '2026-11-07'
event_day + INTERVAL '1 day' = DATE '2026-11-08' | event_day = DATE '2026-11-07'
local_ts + INTERVAL '1 month' = TIMESTAMP '2026-02-28 00:00' | (((local_ts = TIMESTAMP '2026-01-28 00:00:00') OR (local_ts = TIMESTAMP '2026-01-29 00:00:00')) OR (local_ts = TIMESTAMP '2026-01-30 00:00:00')) OR (local_ts = TIMESTAMP '2026-01-31 00:00:00')
instant - INTERVAL '1 day' BETWEEN '2026-11-08' AND '2026-11-09' | (instant >= TIMESTAMPTZ '2026-11-08 19:00:00+00') AND (instant <= TIMESTAMPTZ '2026-11-09 19:00:00+00')
instant + INTERVAL '1 day' IN ('2026-11-08', '2026-11-09') | (instant = TIMESTAMPTZ '2026-11-06 19:00:00+00') OR (instant = TIMESTAMPTZ '2026-11-07 19:00:00+00')
instant - INTERVAL '1 day' = NULL | instant = NULL::TIMESTAMPTZ
instant + NULL::interval < '2026-11-08' | NULL::TIMESTAMPTZ < TIMESTAMPTZ '2026-11-07 19:00:00+00'
## bucketed_columns_compare_with_a_constant
date_trunc('day', instant) = '2026-11-08' | (instant >= TIMESTAMPTZ '2026-11-07 19:00:00+00') AND (instant < TIMESTAMPTZ '2026-11-08 19:00:00+00')
date_trunc('day', instant) <> '2026-11-08' | (instant < TIMESTAMPTZ '2026-11-07 19:00:00+00') OR (instant >= TIMESTAMPTZ '2026-11-08 19:00:00+00')
date_trunc('day', instant, 'UTC') = TIMESTAMPTZ '2026-11-08 00:00+00' | (instant >= TIMESTAMPTZ '2026-11-08 00:00:00+00') AND (instant < TIMESTAMPTZ '2026-11-09 00:00:00+00')
date_trunc('hour', local_ts) = TIMESTAMP '2026-11-08 10:30' | local_ts < TIMESTAMP '-infinity'
date_trunc('hour', local_ts) >= TIMESTAMP '2026-11-08 10:30' | local_ts >= TIMESTAMP '2026-11-08 11:00:00'
date_trunc('month', event_day) = DATE '2026-11-01' | (event_day >= DATE '2026-11-01') AND (event_day <= DATE '2026-11-30')
date_bin('1 hour', instant, TIMESTAMPTZ '2026-01-01 00:00+00') = TIMESTAMPTZ '2026-11-08 10:00+00' | (instant >= TIMESTAMPTZ '2026-11-08 10:00:00+00') AND (instant < TIMESTAMPTZ '2026-11-08 11:00:00+00')
date_bin('15 minutes', local_ts, TIMESTAMP '2026-01-01 00:05') < TIMESTAMP '2026-11-08 10:00' | local_ts < TIMESTAMP '2026-11-08 10:05:00'
## casts_of_a_column_compare_with_a_constant
instant::date = DATE '2026-11-08' | (instant >= TIMESTAMPTZ '2026-11-07 19:00:00+00') AND (instant < TIMESTAMPTZ '2026-11-08 19:00:00+00')
instant::date BETWEEN '2026-11-01' AND '2026-11-07' | (instant >= TIMESTAMPTZ '2026-10-31 19:00:00+00') AND (instant < TIMESTAMPTZ '2026-11-07 19:00:00+00')
instant::date + INTERVAL '1 day' = DATE '2026-11-08' | (instant >= TIMESTAMPTZ '2026-11-06 19:00:00+00') AND (instant < TIMESTAMPTZ '2026-11-07 19:00:00+00')
event_day::timestamp > TIMESTAMP '2026-11-01' | event_day >= DATE '2026-11-02'
local_ts::timestamptz < TIMESTAMPTZ '2026-11-01 00:00+00' | local_ts < TIMESTAMP '2026-11-01 05:00:00'
## computed_values_compare_with_columns_and_each_other
date_trunc('hour', instant) = instant | (date_bin(INTERVAL '3600000000 microseconds', instant, TIMESTAMP '2000-01-01 00:00:00')) = instant
instant <> date_trunc('hour', instant) | (date_bin(INTERVAL '3600000000 microseconds', instant, TIMESTAMP '2000-01-01 00:00:00')) != instant
date_bin('1 hour', instant, TIMESTAMPTZ '2026-01-01') <= instant | (date_bin(INTERVAL '3600000000 microseconds', instant, TIMESTAMP '2025-12-31 19:00:00')) <= instant
event_day + INTERVAL '1 day' = local_ts | ((CAST(event_day AS TIMESTAMP)) + INTERVAL '86400000000 microseconds') = local_ts
date_trunc('hour', instant) IS NULL | (date_bin(INTERVAL '3600000000 microseconds', instant, TIMESTAMP '2000-01-01 00:00:00')) IS NULL
date_trunc('hour', instant) IN (instant, TIMESTAMPTZ '2026-11-01') | ((date_bin(INTERVAL '3600000000 microseconds', instant, TIMESTAMP '2000-01-01 00:00:00')) = instant) OR ((instant >= TIMESTAMPTZ '2026-10-31 19:00:00+00') AND (instant < TIMESTAMPTZ '2026-10-31 20:00:00+00'))
## timestamp_differences_compare_with_intervals
local_ts - local_ts < INTERVAL '1 day' | ((EXTRACT(epoch FROM local_ts)) - (EXTRACT(epoch FROM local_ts))) < NUMERIC '86400'
instant - event_day >= INTERVAL '1 month 2 days 3 seconds' | ((EXTRACT(epoch FROM instant)) - (EXTRACT(epoch FROM (CAST(((CAST(event_day AS TIMESTAMP)) + INTERVAL '-18000000000 microseconds') AS TIMESTAMPTZ))))) >= NUMERIC '2764803'
'2026-11-01' - instant > '1 hour' | (NUMERIC '1793473200' - (EXTRACT(epoch FROM instant))) > NUMERIC '3600'
INTERVAL '0.5 seconds' > instant - TIMESTAMP '2026-11-01' | NUMERIC '0.5' > ((EXTRACT(epoch FROM instant)) - NUMERIC '1793473200')
instant - instant = NULL | ((EXTRACT(epoch FROM instant)) - (EXTRACT(epoch FROM instant))) = NULL::NUMERIC
instant - instant NOT IN (INTERVAL '1 day', '2 days') | NOT ((((EXTRACT(epoch FROM instant)) - (EXTRACT(epoch FROM instant))) = NUMERIC '86400') OR (((EXTRACT(epoch FROM instant)) - (EXTRACT(epoch FROM instant))) = NUMERIC '172800'))
instant - instant BETWEEN INTERVAL '-1 second' AND INTERVAL '1 month' | (((EXTRACT(epoch FROM instant)) - (EXTRACT(epoch FROM instant))) >= NUMERIC '-1') AND (((EXTRACT(epoch FROM instant)) - (EXTRACT(epoch FROM instant))) <= NUMERIC '2592000')
INTERVAL '1 day' = INTERVAL '24 hours' | NUMERIC '86400' = NUMERIC '86400'
## extracted_fields_are_numeric
EXTRACT(year FROM instant) = 2026 | (EXTRACT(year FROM (instant + INTERVAL '18000000000 microseconds'))) = 2026
EXTRACT(year FROM instant) IN (2026, 2027) | ((EXTRACT(year FROM (instant + INTERVAL '18000000000 microseconds'))) = NUMERIC '2026') OR ((EXTRACT(year FROM (instant + INTERVAL '18000000000 microseconds'))) = NUMERIC '2027')
EXTRACT(second FROM local_ts) >= 59.5 | (EXTRACT(second FROM local_ts)) >= NUMERIC '59.5'
EXTRACT(day FROM event_day) + 1 = id | ((EXTRACT(day FROM event_day)) + 1) = id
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

const NUMERIC_WHERE_CONDITIONS: &str = "
## untyped_strings_read_as_numeric_only_beside_numeric_operands
amount = '1.5' | amount = NUMERIC '1.5'
'1.50' = amount | NUMERIC '1.5' = amount
amount < '  -0.010  ' | amount < NUMERIC '-0.01'
fee <> 'NaN' | fee != NUMERIC 'NaN'
fee >= '-Infinity' | fee >= NUMERIC '-Infinity'
'Infinity' > fee | NUMERIC 'Infinity' > fee
fee <= '000.000' | fee <= NUMERIC '0'
amount BETWEEN '1' AND '2.5' | (amount >= NUMERIC '1') AND (amount <= NUMERIC '2.5')
'1.25' NOT BETWEEN fee AND amount | NOT ((NUMERIC '1.25' >= fee) AND (NUMERIC '1.25' <= amount))
NULL::numeric = '1.5' | NULL::NUMERIC = NUMERIC '1.5'
'7' < NULL::decimal(5,2) | NUMERIC '7' < NULL::NUMERIC
1.5 = '1.50' | NUMERIC '1.5' = NUMERIC '1.5'
label = '1.5' | label = '1.5'
## untyped_strings_added_to_numeric_operands_read_as_numeric
amount + '0.5' > fee | (amount + NUMERIC '0.5') > fee
'0.5' + amount > fee | (NUMERIC '0.5' + amount) > fee
fee - '1' < amount | (fee - NUMERIC '1') < amount
1.5 + '2.5' = fee | (NUMERIC '1.5' + NUMERIC '2.5') = fee
NULL::numeric + '1' IS NULL | (NULL::NUMERIC + NUMERIC '1') IS NULL
(amount + fee) - '2' = 0 | ((amount + fee) - NUMERIC '2') = 0
(id + amount) + '1.5' = fee | ((id + amount) + NUMERIC '1.5') = fee
-fee + '1' = amount | ((-fee) + NUMERIC '1') = amount
amount * '0.5' > fee | (amount * NUMERIC '0.5') > fee
'0.5' * amount > fee | (NUMERIC '0.5' * amount) > fee
## arithmetic_results_take_numeric_type_from_any_numeric_operand
(amount + fee) = '1.5' | (amount + fee) = NUMERIC '1.5'
(id + amount) = '1.5' | (id + amount) = NUMERIC '1.5'
'1.5' = (fee - id) | NUMERIC '1.5' = (fee - id)
-amount < '0' | (-amount) < NUMERIC '0'
-(id - fee) >= '-1.25' | (-(id - fee)) >= NUMERIC '-1.25'
(id + 1.5) = '3' | (id + NUMERIC '1.5') = NUMERIC '3'
(id * amount) = '1.5' | (id * amount) = NUMERIC '1.5'
## products_bind_tighter_than_sums_and_comparisons
id * 2 + 1 > id - 3 * id | ((id * 2) + 1) > (id - (3 * id))
id * (2 + id) = 8 | (id * (2 + id)) = 8
id * 2 * id = 8 | ((id * 2) * id) = 8
id * -1 < 0 | (id * (-1)) < 0
id * 2 IS NULL | (id * 2) IS NULL
id * 2 BETWEEN 1 AND 3 * id | ((id * 2) >= 1) AND ((id * 2) <= (3 * id))
## integer_and_numeric_operands_compare_and_add_without_rewriting
id = 1.5 | id = NUMERIC '1.5'
id < amount | id < amount
amount = 1 | amount = 1
fee >= id | fee >= id
NULL::int = 1.5 | NULL::INT = NUMERIC '1.5'
NULL::numeric = 1 | NULL::NUMERIC = 1
id + amount > 0 | (id + amount) > 0
id BETWEEN 0.5 AND fee | (id >= NUMERIC '0.5') AND (id <= fee)
## numeric_constants_follow_postgres_typing
fee = 1_000 | fee = 1000
fee = .5 | fee = NUMERIC '0.5'
fee = 5. | fee = NUMERIC '5'
fee = 0.000 | fee = NUMERIC '0'
fee = 00012.3400 | fee = NUMERIC '12.34'
fee = 9223372036854775807 | fee = 9223372036854775807
fee = 9223372036854775808 | fee = NUMERIC '9223372036854775808'
fee = 9_223_372_036_854_775_808 | fee = NUMERIC '9223372036854775808'
fee = -9223372036854775809 | fee = NUMERIC '-9223372036854775809'
fee = 123456789012345678901234567890 | fee = NUMERIC '123456789012345678901234567890'
id = -9223372036854775808 | id = -9223372036854775808
id = -(9223372036854775808) | id = -9223372036854775808
id = -((9223372036854775808)) | id = -9223372036854775808
id = -9_223_372_036_854_775_808 | id = -9223372036854775808
fee = -1.5 | fee = NUMERIC '-1.5'
fee = -(1.5) | fee = NUMERIC '-1.5'
fee = - -1.5 | fee = NUMERIC '1.5'
fee = -0.0 | fee = NUMERIC '0'
id = -5 | id = (-5)
## scientific_underscored_and_inf_numeric_literals_parse
fee = 1e3 | fee = NUMERIC '1000'
fee = 1.5E-3 | fee = NUMERIC '0.0015'
fee = 1_000.5 | fee = NUMERIC '1000.5'
fee = '1_000.5'::numeric | fee = NUMERIC '1000.5'
fee = ' inf '::numeric | fee = NUMERIC 'Infinity'
fee = '0x1F'::numeric | fee = NUMERIC '31'
id = -09223372036854775808 | id = -9223372036854775808
fee = -(-9223372036854775808) | fee = NUMERIC '9223372036854775808'
fee = (- -1)::numeric | fee = NUMERIC '1'
fee = (-(-1))::numeric | fee = NUMERIC '1'
## literal_casts_to_numeric_apply_the_typmod
fee = '1.5'::numeric | fee = NUMERIC '1.5'
fee = ' 1.5 '::numeric | fee = NUMERIC '1.5'
fee = '1.005'::numeric(5,2) | fee = NUMERIC '1.01'
fee = '-1.005'::numeric(5,2) | fee = NUMERIC '-1.01'
fee = '1.004'::numeric(5,2) | fee = NUMERIC '1'
fee = '0.0012'::numeric(3,5) | fee = NUMERIC '0.0012'
fee = '12000'::numeric(2,-3) | fee = NUMERIC '12000'
fee = '12500'::numeric(2,-3) | fee = NUMERIC '13000'
fee = '1.5'::numeric(1) | fee = NUMERIC '2'
fee = '0.5'::numeric(2,2) | fee = NUMERIC '0.5'
fee = 'NaN'::numeric(3,1) | fee = NUMERIC 'NaN'
fee = 'Infinity'::numeric | fee = NUMERIC 'Infinity'
fee = '-Infinity'::numeric | fee = NUMERIC '-Infinity'
fee = CAST('1.5' AS dec) | fee = NUMERIC '1.5'
fee = CAST('1.25' AS decimal(2,1)) | fee = NUMERIC '1.3'
fee = NUMERIC '1.5' | fee = NUMERIC '1.5'
fee = DECIMAL(5,2) '1.234' | fee = NUMERIC '1.23'
fee = DEC '7' | fee = NUMERIC '7'
fee = 5::numeric | fee = NUMERIC '5'
fee = 5::numeric(5,2) | fee = NUMERIC '5'
fee = (-1)::numeric | fee = NUMERIC '-1'
fee = (-1)::numeric(5,2) | fee = NUMERIC '-1'
fee = -1::numeric | fee = NUMERIC '-1'
fee = (-9223372036854775808)::numeric | fee = NUMERIC '-9223372036854775808'
fee = 1.25::numeric(2,1) | fee = NUMERIC '1.3'
fee = (-1.25)::numeric(2,1) | fee = NUMERIC '-1.3'
fee = 'NaN'::numeric::numeric(2,1) | fee = NUMERIC 'NaN'
fee = NULL::numeric(5,2) | fee = NULL::NUMERIC
fee = NULL::int::numeric | fee = NULL::NUMERIC
fee = NULL::text::numeric(3) | fee = NULL::NUMERIC
## literal_casts_from_numeric_to_integers_round_half_away_from_zero
id = 1.5::int | id = 2
id = 2.5::smallint | id = 3
id = (-2.5)::bigint | id = -3
id = -2.5::int | id = (-3)
id = 1.4999::integer | id = 1
id = '2.5'::numeric::int8 | id = 3
id = 32767.4::smallint | id = 32767
id = (-32768.5)::bigint | id = -32769
id = 9223372036854775807.4::bigint | id = 9223372036854775807
id = (-9223372036854775808.4)::bigint | id = -9223372036854775808
## plain_numeric_casts_of_numeric_columns_and_expressions_are_no_ops
fee::numeric = 1 | fee = 1
amount::numeric > 0 | amount > 0
CAST(amount AS decimal) <= fee::dec | amount <= fee
(fee + 1)::numeric > amount | (fee + 1) > amount
(-fee)::numeric::numeric < 0 | (-fee) < 0
COALESCE(amount, 0)::numeric = 1.5 | (COALESCE(amount, NUMERIC '0')) = NUMERIC '1.5'
## integer_casts_to_numeric_add_a_numeric_zero
id::numeric > amount | (id + NUMERIC '0') > amount
CAST(id AS decimal) = 1.5 | (id + NUMERIC '0') = NUMERIC '1.5'
(id + 1)::numeric < fee | ((id + 1) + NUMERIC '0') < fee
(-id)::dec IS NULL | ((-id) + NUMERIC '0') IS NULL
id::numeric::numeric = 1 | (id + NUMERIC '0') = 1
COALESCE(id, 0)::numeric = 1 | ((COALESCE(id, 0)) + NUMERIC '0') = 1
-id::numeric = '1.5' | (-(id + NUMERIC '0')) = NUMERIC '1.5'
id::numeric BETWEEN 0 AND fee | ((id + NUMERIC '0') >= 0) AND ((id + NUMERIC '0') <= fee)
## casts_that_round_keep_their_target_type
fee::int = 1 | (CAST(fee AS INT)) = 1
CAST(fee AS smallint) <> fee::int8 | (CAST(fee AS INT)) != (CAST(fee AS INT))
(fee + 1)::int > id | (CAST(fee + 1 AS INT)) > id
(-fee)::int IS NULL | (CAST(-fee AS INT)) IS NULL
fee::numeric(5,2) = 1.5 | (CAST(fee AS numeric(5,2))) = NUMERIC '1.5'
CAST(fee AS decimal(5)) > amount | (CAST(fee AS numeric(5,0))) > amount
amount::numeric(10,3) = amount::numeric(10,2) | (CAST(amount AS numeric(10,3))) = amount
amount::numeric::numeric(10,2) = 0 | amount = 0
(amount + 0)::numeric(10,2) = 0 | (CAST(amount + 0 AS numeric(10,2))) = 0
fee::numeric(5,2)::numeric(5,2)::int = 1 | (CAST(CAST(fee AS numeric(5,2)) AS INT)) = 1
id::numeric(5,2) = 1.5 | (CAST(id + NUMERIC '0' AS numeric(5,2))) = NUMERIC '1.5'
(id + 1)::numeric(3,-2) > 0 | (CAST((id + 1) + NUMERIC '0' AS numeric(3,-2))) > 0
fee::int::numeric = fee | ((CAST(fee AS INT)) + NUMERIC '0') = fee
## casts_within_the_integer_and_boolean_types_are_no_ops
id::int = 1 | id = 1
CAST(id AS bigint) <> id::smallint | id != id
(id + 1)::int > 0 | (id + 1) > 0
(id - 1)::int8::int2 = 1 | (id - 1) = 1
flag::bool | flag
NOT CAST(flag AS boolean) | NOT flag
(id = 1)::bool IS NULL | (id = 1) IS NULL
";

const OPAQUE_WHERE_CONDITIONS: &str = "
## opaque_columns_compare_with_each_other_and_with_null
id = other_id | id = other_id
other_id <> id | other_id != id
id IS NULL | id IS NULL
other_id IS NOT NULL | other_id IS NOT NULL
id = NULL | id = NULL
NULL <> other_id | NULL != other_id
NOT (id = other_id) OR other_id IS NULL | (NOT (id = other_id)) OR (other_id IS NULL)
label = 'abc' AND id = other_id | (label = 'abc') AND (id = other_id)
";

#[test]
fn where_conditions_lower_like_postgres() {
    assert_where_rows(SCHEMA, "SELECT id FROM events", WHERE_CONDITIONS);
    assert_where_rows(SCHEMA, "SELECT id FROM ledger", NUMERIC_WHERE_CONDITIONS);
    assert_where_rows(SCHEMA, "SELECT v FROM accounts", OPAQUE_WHERE_CONDITIONS);
}

#[test]
fn between_symmetric_is_not_parsed_by_sqlparser() {
    let err = lower_err(SCHEMA, "SELECT id FROM events WHERE id BETWEEN SYMMETRIC 10 AND 1");
    assert!(matches!(err, FrontendError::SqlParse { .. }), "{err:?}");
}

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
        let err = lower_err(SCHEMA, &sql);
        let FrontendError::InvalidTemporalLiteral { source, .. } = &err else {
            panic!("expected InvalidTemporalLiteral for `{sql}`, got {err:?}");
        };
        let source_ty = match source {
            TemporalError::InvalidSyntax { ty, .. }
            | TemporalError::FieldOutOfRange { ty, .. }
            | TemporalError::TimeZoneDisplacementOutOfRange { ty, .. }
            | TemporalError::OutOfRange { ty, .. }
            | TemporalError::ClockDependent { ty, .. } => ty,
            TemporalError::NamedTimeZone { .. } | TemporalError::Interval(_) => {
                panic!("unexpected {source:?}")
            }
        };
        assert_eq!(source_ty.to_string(), ty, "`{sql}`");
        assert_eq!(err.to_string(), message, "`{sql}`");
        assert_eq!(span_text(&sql, &err), literal, "`{sql}`");
    }
}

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
    assert_error_rows(SCHEMA, "SELECT id FROM events WHERE ", RANGE_ERRORS, is_range_error);
}

const NUMERIC_ERRORS: &str = r#"
## conversion_errors
fee = 'abc'::numeric | 'abc' | invalid input syntax for type numeric: "abc"
fee = NUMERIC '' | '' | invalid input syntax for type numeric: ""
fee = '1.2.3'::numeric(5,2) | '1.2.3' | invalid input syntax for type numeric: "1.2.3"
amount = 'abc' | 'abc' | invalid input syntax for type numeric: "abc"
'' < fee | '' | invalid input syntax for type numeric: ""
amount + 'x' > 0 | 'x' | invalid input syntax for type numeric: "x"
NULL::numeric = 'bogus' | 'bogus' | invalid input syntax for type numeric: "bogus"
fee BETWEEN '1' AND 'two' | 'two' | invalid input syntax for type numeric: "two"
fee = '1000'::numeric(3,0) | '1000' | numeric field overflow: A field with precision 3, scale 0 must round to an absolute value less than 10^3.
fee = '9.995'::numeric(3,2) | '9.995' | numeric field overflow: A field with precision 3, scale 2 must round to an absolute value less than 10^1.
fee = '0.995'::numeric(2,2) | '0.995' | numeric field overflow: A field with precision 2, scale 2 must round to an absolute value less than 1.
fee = 1000::numeric(3) | 1000 | numeric field overflow: A field with precision 3, scale 0 must round to an absolute value less than 10^3.
fee = 'Infinity'::numeric(5,2) | 'Infinity' | numeric field overflow: A field with precision 5, scale 2 cannot hold an infinite value.
fee = '-Infinity'::numeric(1000) | '-Infinity' | numeric field overflow: A field with precision 1000, scale 0 cannot hold an infinite value.
id = 'NaN'::numeric::int | 'NaN' | cannot convert NaN to integer
id = 'Infinity'::numeric::bigint | 'Infinity' | cannot convert infinity to bigint
id = 32767.5::smallint | 32767.5 | smallint out of range
id = 2147483647.5::int | 2147483647.5 | integer out of range
id = (-2147483648.5)::int4 | 2147483648.5 | integer out of range
id = 9223372036854775807.5::bigint | 9223372036854775807.5 | bigint out of range
id = 9223372036854775808::int8 | 9223372036854775808 | bigint out of range
## invalid_typmods_fail_before_the_operand_is_read
fee = NULL::numeric(0,0) | NULL | NUMERIC precision 0 must be between 1 and 1000
fee = NULL::numeric(0) | NULL | NUMERIC precision 0 must be between 1 and 1000
fee = 'abc'::numeric(1001) | 'abc' | NUMERIC precision 1001 must be between 1 and 1000
fee = CAST(1 AS decimal(5,1001)) | 1 | NUMERIC scale 1001 must be between -1000 and 1000
fee = amount::numeric(0) | amount | NUMERIC precision 0 must be between 1 and 1000
fee = missing::numeric(5,1001) | missing | NUMERIC scale 1001 must be between -1000 and 1000
fee = 1.5::dec(5,-1001) | 1.5 | NUMERIC scale -1001 must be between -1000 and 1000
"#;

#[test]
fn numeric_errors_repeat_postgres_messages_and_spans() {
    let is_numeric_error =
        |err: &FrontendError| matches!(err, FrontendError::InvalidNumeric { .. });
    assert_error_rows(SCHEMA, "SELECT id FROM ledger WHERE ", NUMERIC_ERRORS, is_numeric_error);
    let err = lower_err(SCHEMA, "SELECT NULL::numeric(0,0) AS n FROM ledger");
    assert_eq!(err.to_string(), "NUMERIC precision 0 must be between 1 and 1000");
}

const UNSUPPORTED_CONSTRUCTS: &str = "
## temporal_casts_ranges_and_clock_dependent_functions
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
SELECT interval '1 day' AS t FROM events | INTERVAL outside date/time arithmetic | '1 day'
SELECT interval(3) '1 day' AS t FROM events | INTERVAL with a precision | interval
SELECT INTERVAL /* value */ '1 day' AS t FROM events | INTERVAL outside date/time arithmetic | '1 day'
SELECT INTERVAL E'1 day' AS t FROM events | INTERVAL outside date/time arithmetic | E'1 day'
SELECT INTERVAL $$1 day$$ AS t FROM events | INTERVAL outside date/time arithmetic | $$1 day$$
SELECT INTERVAL U&'1 day' AS t FROM events | INTERVAL outside date/time arithmetic | U&'1 day'
SELECT INTERVAL N'1 day' AS t FROM events | INTERVAL outside date/time arithmetic | N'1 day'
## intervals_and_computed_times_outside_supported_forms
SELECT make_interval(days => 1) AS t FROM events | make_interval outside date/time arithmetic | make_interval(days => 1
SELECT instant - instant AS elapsed FROM events | difference of two timestamps outside a comparison with an INTERVAL | instant - instant
SELECT id FROM events WHERE instant - instant IS NULL | difference of two timestamps outside a comparison with an INTERVAL | instant - instant
SELECT id FROM events WHERE event_day - event_day < 5 | difference of two dates | event_day - event_day
SELECT id FROM events WHERE instant - instant < 5 | INTERVAL compared with a value that is not a constant INTERVAL | instant - instant < 5
SELECT id FROM events WHERE instant - instant IN (INTERVAL '1 day', 5) | INTERVAL compared with a value that is not a constant INTERVAL | instant - instant IN (INTERVAL '1 day', 5
SELECT EXTRACT(hour FROM event_day) AS h FROM events | EXTRACT(HOUR FROM ...) on a date | event_day
SELECT EXTRACT(week FROM instant) AS w FROM events | EXTRACT(WEEK FROM ...) | instant
SELECT EXTRACT(year FROM label) AS y FROM events | EXTRACT on a value that is not a date or timestamp | label
SELECT EXTRACT(year FROM '2026-11-08') AS y FROM events | EXTRACT on an untyped literal | '2026-11-08'
SELECT EXTRACT(day FROM INTERVAL '1 day') AS d FROM events | INTERVAL outside date/time arithmetic | '1 day'
SELECT EXTRACT(year FROM now()) AS y FROM events | `now`, which depends on the current time | now
SELECT id FROM events WHERE instant + INTERVAL '1 day' = 5 | INTERVAL arithmetic compared with 5 | instant + INTERVAL '1 day' = 5
SELECT id FROM events WHERE id + INTERVAL '1 day' = 1 | INTERVAL arithmetic on a value that is not a date or timestamp | id
SELECT id FROM events WHERE instant = INTERVAL '1 day' - TIMESTAMPTZ '2026-11-08' | subtracting a value from an INTERVAL | '1 day' - TIMESTAMPTZ '2026-11-08'
SELECT id FROM events WHERE instant = TIMESTAMPTZ '2026-11-08' + (INTERVAL '1 day' + INTERVAL '1 hour') | arithmetic between two INTERVAL values | '1 day' + INTERVAL '1 hour'
SELECT id FROM events WHERE instant = TIMESTAMPTZ '2026-11-08' + INTERVAL '1 day' * 2 | INTERVAL outside date/time arithmetic | '1 day'
SELECT id FROM events WHERE instant = TIMESTAMPTZ '2026-11-08' + INTERVAL '1 12' DAY TO HOUR | INTERVAL with a field range | '1 12'
SELECT id FROM events WHERE instant = TIMESTAMPTZ '2026-11-08' + INTERVAL '1.5' SECOND(0) | INTERVAL with a precision | '1.5'
SELECT id FROM events WHERE instant = TIMESTAMPTZ '2026-11-08' + '1 day'::interval(3) | INTERVAL with a precision | '1 day'
SELECT id FROM events WHERE instant = TIMESTAMPTZ '2026-11-08' + label::interval | cast of a value to INTERVAL | label
SELECT id FROM events WHERE instant = TIMESTAMPTZ '2026-11-08' + make_interval(hours => id) | make_interval with `hours` set to id | id
SELECT id FROM events WHERE instant = TIMESTAMPTZ '2026-11-08' + make_interval(fortnights => 1) | make_interval with the argument `fortnights => 1` | fortnights => 1
SELECT id FROM events WHERE date_trunc(label, instant) = '2026-11-08' | date_trunc to the unit label | label
SELECT id FROM events WHERE date_trunc('fortnight', instant) = '2026-11-08' | date_trunc to the unit 'fortnight' | 'fortnight'
SELECT id FROM events WHERE date_trunc('day', instant, label) = '2026-11-08' | date_trunc with a time zone that is not a string literal | label
SELECT id FROM events WHERE date_trunc('day', '2026-11-08') = instant | date_trunc on an untyped literal | '2026-11-08'
SELECT id FROM events WHERE date_trunc('day', id) = '2026-11-08' | date_trunc on a value that is not a date or timestamp | id
SELECT id FROM events WHERE date_bin('1 hour', instant, instant) = '2026-11-08' | date_bin with an origin that is not constant | date_bin('1 hour', instant, instant
SELECT id FROM events ORDER BY date_trunc('day', instant) | ORDER BY expression | date_trunc('day', instant
SELECT id FROM events WHERE instant >= now() - INTERVAL '7 days' | `now`, which depends on the current time | now
SELECT id FROM events WHERE event_day > CURRENT_DATE - INTERVAL '7 days' | `current_date`, which depends on the current time | CURRENT_DATE
SELECT id FROM events WHERE instant >= CURRENT_TIMESTAMP - '7 days'::interval | `current_timestamp`, which depends on the current time | CURRENT_TIMESTAMP
SELECT id FROM events WHERE instant < '2026-11-08' AND date_trunc('day', instant) = date_trunc('day', now()) | `now`, which depends on the current time | now
## unsupported_casts_of_typed_nulls_literals_and_columns
SELECT NULL::int::bool AS f FROM events | cast of INT to BOOL (PostgreSQL casts only a 4-byte integer to boolean, and sqlws INT does not keep the width) | NULL
SELECT NULL::integer::boolean AS f FROM events | cast of INT to BOOL (PostgreSQL casts only a 4-byte integer to boolean, and sqlws INT does not keep the width) | NULL
SELECT NULL::real AS n FROM events | cast to REAL | NULL
SELECT NULL::double precision AS n FROM events | cast to DOUBLE PRECISION | NULL
SELECT NULL::char(3) AS c FROM events | cast to CHAR(3) | NULL
SELECT NULL::bpchar AS c FROM events | cast to bpchar | NULL
SELECT NULL::json AS j FROM events | cast to JSON | NULL
SELECT NULL::time AS t FROM events | cast to TIME | NULL
SELECT NULL::interval AS t FROM events | cast to INTERVAL | NULL
SELECT CAST(NULL AS interval) AS t FROM events | cast to INTERVAL | NULL
SELECT NULL:: /* type */ interval AS t FROM events | cast to INTERVAL | NULL
SELECT CAST(NULL AS /* type */ interval) AS t FROM events | cast to INTERVAL | NULL
SELECT NULL::varchar(0) AS v FROM events | cast to VARCHAR(0) | NULL
SELECT NULL::varchar(10485761) AS v FROM events | cast to VARCHAR(10485761) | NULL
SELECT NULL::int4(5) AS v FROM events | cast to INT4(5) | NULL
SELECT NULL::text(5) AS v FROM events | cast to TEXT(5) | NULL
SELECT '5'::int AS n FROM events | cast of a string literal to INT | '5'
SELECT 5::bigint AS n FROM events | cast of INT literal to BIGINT | 5
SELECT TRUE::bool AS f FROM events | cast of BOOL literal to BOOL | TRUE
SELECT label::text AS t FROM events | cast of column `label` to TEXT | label
SELECT id::text AS t FROM events | cast of column `id` to TEXT | id
SELECT COUNT(*)::text AS t FROM events | cast of a non-constant expression to TEXT | COUNT
SELECT label::int AS n FROM events | cast of column `label` to INT | label
SELECT COALESCE(label, '0')::numeric AS n FROM events | cast of a non-constant expression to NUMERIC | COALESCE(label, '0'
SELECT flag::int AS n FROM events | cast of column `flag` to INT | flag
SELECT flag::numeric AS n FROM events | cast of column `flag` to NUMERIC | flag
SELECT id::bool AS f FROM events | cast of column `id` to BOOL | id
SELECT event_day::int AS n FROM events | cast of column `event_day` to INT | event_day
SELECT MAX(instant)::timestamptz AS t FROM events | cast of a non-constant expression to TIMESTAMPTZ | MAX(instant
SELECT COUNT(*) AS n, (id + 1)::numeric AS m FROM events | ungrouped column `id` in aggregate query | id
## unmodelled_numeric_casts_are_unsupported
SELECT 1.5::text AS t FROM ledger | cast of NUMERIC literal to TEXT | 1.5
SELECT fee::text AS t FROM ledger | cast of column `fee` to TEXT | fee
SELECT (fee + 1)::text AS t FROM ledger | cast of a non-constant expression to TEXT | fee + 1
SELECT fee::bool AS f FROM ledger | cast of column `fee` to BOOL | fee
SELECT NULL::decimal unsigned AS n FROM ledger | cast to DECIMAL UNSIGNED | NULL
SELECT NULL::bignumeric AS n FROM ledger | cast to BIGNUMERIC | NULL
## casts_from_opaque_columns_and_to_unmodelled_types_are_rejected
SELECT v FROM accounts WHERE id::text = label | cast of column `id` to TEXT | id
SELECT id::int AS n FROM accounts | cast of column `id` to INT | id
SELECT CAST(other_id AS numeric) AS n FROM accounts | cast of column `other_id` to NUMERIC | other_id
SELECT v FROM accounts WHERE id = NULL::opaque | cast to opaque | NULL
SELECT v FROM accounts WHERE id = 'abc'::uuid | cast to UUID | 'abc'
";

#[test]
fn unsupported_constructs_report_the_construct_and_span() {
    assert_unsupported_rows(SCHEMA, UNSUPPORTED_CONSTRUCTS);
}

const INTERVAL_ERRORS: &str = r#"
instant >= '2026-12-14' - interval '7 days' | '2026-12-14' | interval field value out of range: "2026-12-14"
instant = TIMESTAMPTZ '2026-11-08' + INTERVAL '1 fortnight' | '1 fortnight' | invalid input syntax for type interval: "1 fortnight"
instant = TIMESTAMPTZ '2026-11-08' + INTERVAL '999999999 years' | '999999999 years' | interval field value out of range: "999999999 years"
instant = TIMESTAMPTZ '2026-11-08' + INTERVAL 'P1D' | 'P1D' | ISO 8601 interval input "P1D" is not supported
date_bin('1 month', instant, TIMESTAMPTZ '2026-01-01') = '2026-11-08' | date_bin('1 month', instant, TIMESTAMPTZ '2026-01-01' | timestamps cannot be binned into intervals containing months or years
date_bin('0 hours', instant, TIMESTAMPTZ '2026-01-01') = '2026-11-08' | date_bin('0 hours', instant, TIMESTAMPTZ '2026-01-01' | stride must be greater than zero
date_trunc('day', instant, 'Mars/Base') = '2026-11-08' | 'Mars/Base' | time zone "Mars/Base" not recognized
"#;

#[test]
fn interval_errors_repeat_postgres_messages_and_spans() {
    assert_error_rows(SCHEMA, "SELECT id FROM events WHERE ", INTERVAL_ERRORS, |err| {
        matches!(err, FrontendError::InvalidTemporalLiteral { .. })
    });
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Postgres16 {
    Casts,
    CannotCast,
}

use Postgres16::{CannotCast as NO, Casts as OK};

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
        assert_unsupported(&sql, &lower_err(SCHEMA, &sql), INT_TO_BOOL, "NULL");
        return;
    }
    match postgres {
        Postgres16::Casts => {
            let ty = target_type.sql_type().to_string().to_lowercase();
            assert_outcome(SCHEMA, &sql, &format!("v {ty}"));
        }
        Postgres16::CannotCast => {
            let err = lower_err(SCHEMA, &sql);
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

const INVALID_CASTS: &str = "
## typed_null_casts
SELECT id FROM events WHERE event_day = NULL::int::date | NULL | cannot cast type INT to DATE
SELECT id FROM events WHERE id = CAST(CAST(NULL AS boolean) AS bigint) | NULL | cannot cast type BOOL to BIGINT
SELECT NULL::timestamptz::int2 AS n FROM events | NULL | cannot cast type TIMESTAMPTZ to SMALLINT
SELECT id FROM events WHERE (NULL::date)::boolean | NULL | cannot cast type DATE to BOOL
SELECT id FROM events WHERE instant = NULL::bool::timestamptz | NULL | cannot cast type BOOL to TIMESTAMPTZ
SELECT NULL::bool::numeric AS n FROM events | NULL | cannot cast type BOOL to NUMERIC
SELECT NULL::date::numeric(5,2) AS n FROM events | NULL | cannot cast type DATE to NUMERIC
SELECT NULL::numeric::boolean AS f FROM events | NULL | cannot cast type NUMERIC to BOOL
## casts_between_numeric_literals_and_bool_or_temporal_types
SELECT 1.5::bool AS f FROM ledger | 1.5 | cannot cast type NUMERIC to BOOL
SELECT 1.5::date AS d FROM ledger | 1.5 | cannot cast type NUMERIC to DATE
SELECT 'NaN'::numeric::timestamptz AS t FROM ledger | 'NaN' | cannot cast type NUMERIC to TIMESTAMPTZ
SELECT DATE '2026-01-01'::numeric AS n FROM ledger | '2026-01-01' | cannot cast type DATE to NUMERIC
SELECT TRUE::numeric AS n FROM ledger | TRUE | cannot cast type BOOL to NUMERIC
SELECT FALSE::decimal(5,2) AS n FROM ledger | FALSE | cannot cast type BOOL to NUMERIC
";

#[test]
fn casts_postgres_lacks_report_its_errors_and_spans() {
    let is_cast_error = |err: &FrontendError| matches!(err, FrontendError::InvalidCast { .. });
    assert_error_rows(SCHEMA, "", INVALID_CASTS, is_cast_error);
}

const TYPE_MISMATCHES: &str = "
## typed_null_and_temporal_operands_keep_their_types
SELECT id FROM events WHERE NULL::int = label | type mismatch in equality comparison: expected INT, found TEXT
SELECT id FROM events WHERE label = NULL::date | type mismatch in equality comparison: expected TEXT, found DATE
SELECT id FROM events WHERE NULL::text = event_day | type mismatch in equality comparison: expected TEXT, found DATE
SELECT id FROM events WHERE id = NULL::bool | type mismatch in equality comparison: expected INT, found BOOL
SELECT id FROM events WHERE id BETWEEN NULL::date AND 5 | type mismatch in ordering comparison: expected INT, found DATE
SELECT id FROM events WHERE NULL::int | predicate must have type BOOL, found INT
SELECT NULL::int = label AS same FROM events | type mismatch in equality comparison: expected INT, found TEXT
SELECT id FROM events WHERE event_day < local_ts | type mismatch in ordering comparison: expected DATE, found TIMESTAMP
## operands_still_type_check_against_other_types
SELECT id FROM ledger WHERE label = 1.5 | type mismatch in equality comparison: expected TEXT, found NUMERIC
SELECT id FROM ledger WHERE posted_on < fee | type mismatch in ordering comparison: expected DATE, found NUMERIC
SELECT id FROM ledger WHERE fee + flag = 1 | type mismatch in arithmetic operand: expected NUMERIC, found BOOL
SELECT id FROM ledger WHERE id + '1.5' = 0 | type mismatch in arithmetic operand: expected INT, found TEXT
SELECT id FROM ledger WHERE id * '1.5' = 0 | type mismatch in arithmetic operand: expected INT, found TEXT
SELECT id * flag AS n FROM ledger | type mismatch in arithmetic operand: expected INT, found BOOL
SELECT label * fee AS n FROM ledger | type mismatch in arithmetic operand: expected NUMERIC, found TEXT
SELECT posted_on * 2 AS n FROM ledger | type mismatch in arithmetic operand: expected INT, found DATE
SELECT (label + 1)::int AS n FROM ledger | type mismatch in arithmetic operand: expected INT, found TEXT
SELECT a.id::numeric AS n FROM ledger a JOIN events e ON a.amount = e.label | type mismatch in equality comparison: expected NUMERIC, found TEXT
## opaque_operands_reject_ordering_arithmetic_sum_and_other_types
SELECT v FROM accounts WHERE id < other_id | type mismatch in ordering comparison: expected INT, found OPAQUE
SELECT v FROM accounts WHERE id >= v | type mismatch in ordering comparison: expected INT, found OPAQUE
SELECT id + 1 AS next FROM accounts | type mismatch in arithmetic operand: expected INT, found OPAQUE
SELECT id * 2 AS doubled FROM accounts | type mismatch in arithmetic operand: expected INT, found OPAQUE
SELECT id + 'a' AS next FROM accounts | type mismatch in arithmetic operand: expected INT, found OPAQUE
SELECT -id AS neg FROM accounts | type mismatch in unary negation operand: expected INT, found OPAQUE
SELECT v FROM accounts WHERE id = label | type mismatch in equality comparison: expected OPAQUE, found TEXT
SELECT v FROM accounts WHERE label <> id | type mismatch in equality comparison: expected TEXT, found OPAQUE
SELECT v FROM accounts WHERE id = NULL::text | type mismatch in equality comparison: expected OPAQUE, found TEXT
SELECT v FROM accounts WHERE id = 1 | type mismatch in equality comparison: expected OPAQUE, found INT
SELECT v FROM accounts WHERE id = 1.5 | type mismatch in equality comparison: expected OPAQUE, found NUMERIC
SELECT v FROM accounts WHERE NOT id | type mismatch in NOT operand: expected BOOL, found OPAQUE
SELECT v FROM accounts WHERE id | predicate must have type BOOL, found OPAQUE
SELECT SUM(other_id) AS total FROM accounts | type mismatch in SUM argument: expected INT, found OPAQUE
";

#[test]
fn type_mismatches_are_ir_errors_spanning_the_select() {
    for [sql, message] in rows(TYPE_MISMATCHES) {
        let err = lower_err(SCHEMA, sql);
        assert_eq!(ir_source(&err).to_string(), message, "`{sql}`");
        let spanned = span_text(sql, &err);
        assert!(spanned.starts_with("SELECT ") && sql.starts_with(spanned), "`{sql}`: {spanned}");
    }
}

const LITERAL_COMPARISON: &str = "comparing an opaque column with a string literal (literal \
     parsing and equivalence depend on the unmodelled PostgreSQL type)";

const OPAQUE_LITERAL_COMPARISONS: &str = "
SELECT v FROM accounts WHERE id = 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11' AND id = 'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11' | 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'
SELECT v FROM accounts WHERE 'abc' = id | 'abc'
SELECT v FROM accounts WHERE id <> 'abc' | 'abc'
SELECT v FROM accounts WHERE 'abc' != other_id | 'abc'
SELECT v FROM accounts WHERE other_id = ('abc') | 'abc'
SELECT v FROM accounts WHERE id = '' | ''
SELECT v FROM accounts WHERE id < 'abc' | 'abc'
SELECT v FROM accounts WHERE id BETWEEN 'a' AND 'b' | 'a'
SELECT v FROM accounts WHERE id NOT BETWEEN other_id AND 'b' | 'b'
SELECT v FROM accounts WHERE 'a' BETWEEN id AND other_id | 'a'
SELECT v FROM accounts WHERE v = 1 OR NOT (id = 'abc') | 'abc'
SELECT id = 'abc' AS same FROM accounts | 'abc'
SELECT s.session_id FROM sessions s LEFT JOIN accounts a ON a.id = s.account_id AND s.account_id = 'abc' | 'abc'
WITH c AS (SELECT id FROM accounts) SELECT id FROM c WHERE id = 'abc' | 'abc'
";

#[test]
fn string_literals_and_uuid_spellings_compared_with_opaque_operands_are_rejected_on_either_side() {
    for [sql, literal] in rows(OPAQUE_LITERAL_COMPARISONS) {
        assert_unsupported(sql, &lower_err(SCHEMA, sql), LITERAL_COMPARISON, literal);
    }
}

const OPAQUE_OUTPUT_COLUMNS: &str = "
SELECT a.id, s.account_id, s.session_id FROM accounts a LEFT JOIN sessions s ON a.id = s.account_id | id opaque not null, account_id opaque, session_id int
SELECT a.id FROM accounts a JOIN accounts b ON a.id <> b.id AND a.v = b.v | id opaque not null
SELECT account_id, COUNT(account_id) AS n, COUNT(*) AS total FROM sessions GROUP BY account_id | account_id opaque, n int not null, total int not null
SELECT DISTINCT other_id FROM accounts | other_id opaque
";

#[test]
fn opaque_columns_join_group_deduplicate_and_count() {
    assert_outcomes(SCHEMA, OPAQUE_OUTPUT_COLUMNS);
}

fn assert_rejected_mentioning(schema: &str, sql: &str, needle: &str) {
    let err = lower_err(schema, sql);
    assert!(err.to_string().contains(needle), "{err}");
    span_text(sql, &err);
}

const UNKNOWN_EQUALITY_REJECTIONS: &str = "
SELECT COUNT(DISTINCT id) AS n FROM accounts | COUNT(DISTINCT
SELECT COUNT(*) AS n FROM accounts ORDER BY COUNT(DISTINCT id) | COUNT(DISTINCT
WITH a AS (SELECT id FROM accounts) SELECT COUNT(DISTINCT id) AS n FROM a | COUNT(DISTINCT
SELECT v FROM accounts WHERE id IN (id) | opaque
SELECT v FROM accounts WHERE id NOT IN (NULL) | opaque
SELECT v FROM accounts WHERE NULL IN (NULL, other_id) | opaque
";

#[test]
fn count_distinct_in_lists_and_text_patterns_require_known_equality_of_opaque_operands() {
    for [sql, needle] in rows(UNKNOWN_EQUALITY_REJECTIONS) {
        assert_rejected_mentioning(SCHEMA, sql, needle);
    }
    lower_ok(SCHEMA, "SELECT COUNT(ALL id) AS n FROM accounts");
    let collated =
        SCHEMA.replacen("[session]", "[session]\ntext_collation = \"builtin_c_utf8\"", 1);
    assert_rejected_mentioning(&collated, "SELECT v FROM accounts WHERE id LIKE 'a%'", "OPAQUE");
}

#[test]
fn coalesce_resolves_nullable_inputs_literals_and_aggregates() {
    assert_plan_report(
        SCHEMA,
        "
SELECT COALESCE(label, 'unknown') AS name, COALESCE(amount, 0) AS total FROM ledger
  Project [COALESCE(label, 'unknown') AS name, COALESCE(amount, NUMERIC '0') AS total]
    Scan public.ledger
  columns: name text not null, total numeric not null

SELECT COALESCE(amount, NULL, 0, 1.5) AS total FROM ledger
  Project [COALESCE(amount, COALESCE(NULL::NUMERIC, COALESCE(NUMERIC '0', NUMERIC '1.5'))) AS total]
    Scan public.ledger
  columns: total numeric not null
",
    );
    assert_outcomes(
        SCHEMA,
        "
SELECT CoAlEsCe(label, 'unknown') FROM events | coalesce text not null
SELECT COALESCE(NULL, NULL) AS x, COALESCE(NULL, 'a') AS y FROM events | x text, y text not null
SELECT COALESCE(NULL, flag) AS x, COALESCE(flag, false) AS y FROM events | x bool, y bool not null
SELECT COALESCE(event_day, '2026-01-01') AS d FROM events | d date not null
SELECT COALESCE(amount, 0) AS a, COALESCE(-1, fee) AS b FROM ledger | a numeric not null, b numeric not null
SELECT COALESCE(amount, fee) AS n FROM ledger WHERE COALESCE(flag, false) | n numeric
SELECT COALESCE(NULL::int, amount) AS n FROM ledger | n numeric
SELECT COALESCE(amount::int, id) AS n, COALESCE(amount::numeric(5,1), 0) AS m FROM ledger | n int not null, m numeric not null
SELECT COALESCE(amount, '2.5') + '1' AS n FROM ledger | n numeric not null
SELECT COALESCE(SUM(id), 0) AS s, COALESCE(MAX(id), 0) AS m FROM ledger WHERE false | s int not null, m int not null
SELECT COALESCE(SUM(amount), 0) AS s, COALESCE(MAX(amount), 0) AS m FROM ledger | s numeric not null, m numeric not null
SELECT COALESCE(SUM(amount), MAX(amount)) AS n FROM ledger | n numeric
SELECT COALESCE(NULL, COALESCE(MAX(id), 0)) AS n FROM ledger GROUP BY label | n int not null
SELECT COALESCE(label, 'unknown') AS name, COUNT(*) AS n FROM events GROUP BY label | name text not null, n int not null
SELECT COALESCE(id, 0, 1) AS n, COALESCE(amount, fee, NULL) AS m FROM ledger | n int not null, m numeric
SELECT COALESCE(NULL, label, 'a') FROM events | coalesce text not null
SELECT COALESCE(NULL, NULL, NULL) AS x, COALESCE(event_day, NULL, '2026-01-01') AS d FROM events | x text, d date not null
SELECT COALESCE(SUM(id), MAX(id), 0) AS n FROM ledger WHERE COALESCE(flag, NULL, false) | n int not null
WITH t AS (SELECT COALESCE(id, NULL, 0) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s int
WITH t AS (SELECT COALESCE(id, NULL, 0::bigint) AS n FROM ledger) SELECT SUM(n) AS s FROM t | unsupported
WITH t AS (SELECT COALESCE(id, NULL::bigint, 0) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT COALESCE(id, 0, SUM(id)) AS n FROM ledger GROUP BY id) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT COALESCE(SUM(id), 0) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT COALESCE(NULL::bigint, 0) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
",
    );
}

#[test]
fn coalesce_preserves_only_matching_declared_numeric_modifiers() {
    let fixed = Some(sqlws_ir::NumericTypmod::new(10, 2).unwrap());
    for (args, expected) in [
        ("amount, amount", fixed),
        ("amount, NULL::numeric(10,2)", fixed),
        ("amount, 0::numeric(10,2)", fixed),
        ("COALESCE(amount, amount), amount", fixed),
        ("amount, amount, amount", fixed),
        ("amount, NULL::numeric(10,2), 0::numeric(10,2)", fixed),
        ("amount, amount, fee", None),
        ("amount, fee, amount", None),
        ("amount, amount, NULL", None),
        ("amount, fee::numeric(10,2)", fixed),
        ("amount, fee::numeric(10,3)", None),
        ("amount, NULL::numeric(10,3)", None),
        ("amount, amount::numeric", None),
        ("amount, fee", None),
        ("amount, NULL", None),
        ("amount, 0", None),
        ("MAX(amount), NULL::numeric(10,2)", None),
    ] {
        let sql = format!("SELECT COALESCE({args}) AS n FROM ledger");
        let output = lower_ok(SCHEMA, &sql).output_schema;
        assert_eq!(output.columns[0].ty.typmod, expected, "{sql}");
    }
}

#[test]
fn computed_aggregate_arguments_keep_integer_width_and_numeric_scale() {
    assert_outcomes(
        SCHEMA,
        "
WITH t AS (SELECT SUM(id + 1) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT MAX(id + 1) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s int
WITH t AS (SELECT MAX(id + 3000000000) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
WITH t AS (SELECT id + 3000000000 AS k FROM ledger GROUP BY id + 3000000000) SELECT SUM(k) AS s FROM t | s numeric
WITH t AS (SELECT id + 1 AS k FROM ledger GROUP BY id + 1) SELECT SUM(k) AS s FROM t | s int
WITH t AS (SELECT id + NULL::bigint AS k FROM ledger GROUP BY id + NULL::int, id + NULL::bigint) SELECT SUM(k) AS s FROM t | s numeric
WITH t AS (SELECT id + NULL::int AS k FROM ledger GROUP BY id + NULL::bigint, id + NULL::int) SELECT SUM(k) AS s FROM t | s int
SELECT AVG(COALESCE(amount, amount)) AS m, SUM(amount + fee) AS s FROM ledger | m numeric, s numeric
WITH t AS (SELECT MAX(id) FILTER (WHERE id > 1) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s int
WITH t AS (SELECT SUM(id) FILTER (WHERE id > 1) AS n FROM ledger) SELECT SUM(n) AS s FROM t | s numeric
SELECT AVG(amount) FILTER (WHERE id > 1) AS m, SUM(amount) FILTER (WHERE id > 1) AS s FROM ledger | m numeric, s numeric
SELECT AVG(COALESCE(amount, 0)) AS m FROM ledger | unsupported
SELECT AVG(COALESCE(amount, fee)) AS m FROM ledger | unsupported
SELECT event_day <= '2026-01-01' AS early, COUNT(*) AS n FROM events GROUP BY event_day <= DATE '2026-01-01' | early bool, n int not null
",
    );
    let query =
        "SELECT COALESCE(amount, amount) AS k FROM ledger GROUP BY COALESCE(amount, amount)";
    let scale = Some(sqlws_ir::NumericTypmod::new(10, 2).unwrap());
    assert_eq!(lower_ok(SCHEMA, query).output_schema.columns[0].ty.typmod, scale);
}

#[test]
fn coalesce_rejects_invalid_calls_and_unmodeled_conversions() {
    for expr in [
        "COALESCE()",
        "COALESCE(id)",
        "COALESCE(DISTINCT id, 0)",
        "COALESCE(DISTINCT id, 0, 1)",
        "COALESCE(id, 0, fallback => 1)",
        "COALESCE(id, 0, 1) FILTER (WHERE true)",
        "COALESCE(id, fallback => 0)",
        "COALESCE(id, 0 ORDER BY id)",
        "COALESCE(id, 0) OVER ()",
        "COALESCE(id, 0) FILTER (WHERE true)",
        "COALESCE(*, 0)",
        "COALESCE(other(id), 0)",
        r#"COALESCE("SUM"(id), 0)"#,
        "public.coalesce(id, 0)",
        r#""coalesce"(id, 0)"#,
        "COALESCE(label, 0)",
        "COALESCE(id, amount)",
        "COALESCE(id, 0, amount)",
        "COALESCE(label, 'a', 0)",
        "COALESCE(amount, 0, 'not a number')",
        "COALESCE(amount, 'not a number')",
        "COALESCE(id, amount::numeric(10,0))",
        "COALESCE(amount, 999::numeric(2,0))",
        "COALESCE(id, 1 / 0)",
        "COALESCE(SUM(id), id)",
    ] {
        let sql = format!("SELECT {expr} AS v FROM ledger");
        let error = lower_err(SCHEMA, &sql);
        span_text(&sql, &error);
    }
    assert_rejected_mentioning(
        SCHEMA,
        "SELECT COALESCE(id, other_id) AS v FROM accounts",
        "opaque",
    );
    assert_rejected_mentioning(
        SCHEMA,
        "SELECT COALESCE(NULL, NULL, other_id) AS v FROM accounts",
        "opaque",
    );
}

const PLAYERS: &str = "players(player_id int, team_id int, score int, games int, amount numeric)";

#[test]
fn safe_division_binds_one_probe_per_division_with_its_operands() {
    let schema = parse_schema(PLAYERS);
    let cases: &[(&str, &[usize])] = &[
        ("SELECT player_id, score::numeric / games AS rate FROM players", &[2]),
        ("SELECT player_id, score::numeric / NULLIF(games, 0) AS rate FROM players", &[3]),
        ("SELECT COUNT(score)::numeric / COUNT(*) AS share FROM players", &[2]),
        ("SELECT COUNT(score)::numeric / NULLIF(COUNT(*), 0) AS share FROM players", &[3]),
        ("SELECT team_id, SUM(score) / COUNT(*) AS rate FROM players GROUP BY team_id", &[2]),
        ("SELECT score / games AS rate FROM players WHERE games <> 0", &[2]),
        ("SELECT amount / NULLIF(games, 1) AS rate FROM players", &[3]),
        ("SELECT amount::int / games AS rate FROM players", &[2]),
        ("SELECT score / amount::numeric(12, 2) AS rate FROM players", &[2]),
        ("SELECT score / NULLIF(amount::int, 0) AS rate FROM players", &[3]),
        ("SELECT (score / NULLIF(games, -1)) AS rate FROM players", &[3]),
        ("SELECT score / NULLIF(games, NULL::int) AS rate FROM players", &[3]),
        ("SELECT NULL / games AS rate, score / NULL AS other FROM players", &[2, 2]),
        ("SELECT NULL::int / 0 AS rate, score / NULL::int AS other FROM players", &[2, 2]),
        ("SELECT 1 / 0 AS rate FROM players WHERE false", &[2]),
        (
            "SELECT 'NaN'::numeric / 0 AS rate, 'Infinity'::numeric / -0 AS other FROM players",
            &[2, 2],
        ),
        (
            "SELECT p.score / q.games AS rate FROM players p \
             JOIN players q ON p.team_id = q.team_id WHERE q.games > 0",
            &[2],
        ),
        (
            "SELECT '/' AS unit, score / games AS rate, amount / NULLIF(games, 0) AS other \
             FROM players /* / */",
            &[2, 3],
        ),
        ("SELECT CASE WHEN games > 0 THEN score / games ELSE 0 END AS rate FROM players", &[2]),
        (
            "SELECT CASE games WHEN 0 THEN amount / 2 ELSE (score / NULLIF(games, 1)) END AS rate, \
             score / games AS other FROM players",
            &[2, 3, 2],
        ),
        (
            "SELECT (CASE WHEN games > 0 THEN CASE WHEN score > 0 THEN score / games END \
             ELSE games / score END) AS rate FROM players",
            &[2, 2],
        ),
        ("SELECT CASE WHEN COUNT(*) > 0 THEN SUM(score) / COUNT(*) END AS rate FROM players", &[2]),
        ("SELECT score / CASE WHEN games > 0 THEN games END AS rate FROM players", &[2]),
    ];
    for &(query, operand_counts) in cases {
        let sql = format!("-- @law safe_division()\n{query}");
        let prepared = prepare_query(&sql, &schema, None)
            .unwrap_or_else(|err| panic!("`{sql}` should prepare, got {err:?}"));
        let probes = &prepared.spec.laws[0].probes;
        let actual: Vec<_> = probes
            .iter()
            .map(|probe| validate_plan(schema.catalog(), &probe.rows).unwrap().columns.len())
            .collect();
        assert_eq!(actual, operand_counts, "{sql}");
    }
}

#[test]
fn safe_division_without_division_preserves_ordinary_lowering_and_value_laws() {
    let schema = parse_schema(PLAYERS);
    for query in [
        "SELECT player_id, 'a/b' AS label FROM players /* score / games */",
        "SELECT player_id FROM players WHERE games > 0 -- score / games",
        "WITH p AS (SELECT player_id FROM players) SELECT player_id FROM p ORDER BY player_id LIMIT 1",
        "SELECT player_id FROM (SELECT player_id FROM players) p",
    ] {
        let sql = format!("-- @law safe_division()\n-- @law not_null(player_id)\n{query}");
        let ordinary = lower_ok(PLAYERS, &sql);
        let prepared = prepare_query(&sql, &schema, None).unwrap();
        assert_eq!(prepared.plan, ordinary.plan, "{sql}");
        assert_eq!(prepared.output_schema, ordinary.output_schema, "{sql}");
        assert_eq!(prepared.spec.laws.len(), 2, "{sql}");
        assert!(prepared.spec.laws[0].probes[0].says.0.is_empty(), "{sql}");
    }
    let sql = "-- @law safe_division()\nSELECT mystery(score) AS rate FROM players";
    assert!(prepare_query(sql, &schema, None).is_err());
}

#[test]
fn safe_division_rejects_uninspected_or_unsupported_divisions() {
    let schema = parse_schema(PLAYERS);
    for query in [
        "SELECT 1 / 2foo FROM players",
        "SELECT 1 / 2AS rate FROM players",
        "SELECT (score / games) / 2 AS rate FROM players",
        "SELECT score / (games / 2) AS rate FROM players",
        "SELECT score / NULLIF(games, score / 2) AS rate FROM players",
        "SELECT COALESCE(score / games, 0) AS rate FROM players",
        "SELECT SUM(score / games) AS rate FROM players",
        "SELECT score FROM players WHERE score / games > 0",
        "SELECT score / games AS rate FROM players WHERE amount / games > 0",
        "SELECT p.score FROM players p JOIN players q ON p.score / q.games > 0",
        "SELECT score FROM players ORDER BY score / games",
        "SELECT score / games AS rate FROM players ORDER BY player_id LIMIT 1",
        "SELECT DISTINCT score / games AS rate FROM players",
        "SELECT score FROM players WHERE EXISTS (SELECT score / games AS rate FROM players)",
        "WITH p AS (SELECT score / games AS rate FROM players) SELECT rate FROM p",
        "WITH unused AS (SELECT score / games AS rate FROM players) SELECT score FROM players",
        "WITH p AS (SELECT score, games FROM players) SELECT score / games AS rate FROM p",
        "SELECT score / games AS rate FROM (SELECT score, games FROM players) p",
        "SELECT p.rate FROM (SELECT score / games AS rate FROM players) p",
        "SELECT q.score / q.games AS rate FROM players p \
         JOIN (SELECT score, games FROM players) q ON true",
        "SELECT (score / games)::numeric AS rate FROM players",
        "SELECT (score / games)::numeric(12, 2) AS rate FROM players",
        "SELECT (score / games)::int AS rate FROM players",
        "SELECT NULL / NULL AS rate FROM players",
        "SELECT (score > 0) / games AS rate FROM players",
        "SELECT score / 'text'::text AS rate FROM players",
        "SELECT score / NULLIF(games, false) AS rate FROM players",
        "SELECT score / NULLIF(games) AS rate FROM players",
    ] {
        let sql = format!("-- @law safe_division()\n{query}");
        assert!(prepare_query(&sql, &schema, None).is_err(), "{sql}");
    }
}

#[test]
fn a_case_that_hides_a_division_from_the_check_is_refused_by_name() {
    let schema = parse_schema(PLAYERS);
    let nested = "division outside a top-level SELECT item or a CASE result in one";
    let untyped = "CASE with a division and a string or parameter without a type";
    for (case, expected) in [
        ("CASE WHEN score / games > 1 THEN 1 END", nested),
        ("CASE score / games WHEN 1 THEN 1 END", nested),
        ("CASE WHEN games > 0 THEN score / games + 1 END", nested),
        ("CASE WHEN games > 0 THEN COALESCE(score / games, 0) END", nested),
        ("CASE WHEN games > 0 THEN score / games ELSE '1.5' END", untyped),
        ("CASE WHEN games > 0 THEN score / games ELSE TRUE END", "incompatible CASE types"),
        ("CASE WHEN mystery(games) THEN score / games END", "mystery"),
        ("CASE WHEN games THEN score / games END", "type mismatch in CASE condition"),
    ] {
        let sql = format!("-- @law safe_division()\nSELECT {case} AS rate FROM players");
        let error = prepare_query(&sql, &schema, None).err();
        let error = error.unwrap_or_else(|| panic!("`{sql}` should be refused")).to_string();
        assert!(error.contains(expected), "{sql}: {error}");
    }
}

#[test]
fn division_checks_percentages_only_when_zero_forces_both_counts_to_zero() {
    let schema = parse_schema(PLAYERS);
    for query in [
        "SELECT 100.0 * COUNT(*) FILTER (WHERE score > 0) / COUNT(*) FROM players",
        "SELECT COUNT(score) FILTER (WHERE games > 0) * 100.0 / NULLIF(COUNT(*), 0) FROM players",
        "SELECT COUNT(*) FILTER (WHERE games IS NULL)::numeric / COUNT(*) FROM players",
        "SELECT COUNT(DISTINCT CASE WHEN games > 0 THEN score END) / COUNT(score) FROM players",
        "SELECT COUNT(CASE WHEN games > 0 THEN games ELSE NULL END) / COUNT(*) FROM players",
        "SELECT 0.5 * COUNT(score) / COUNT(DISTINCT players.score) FROM players",
        "SELECT 100.0 * SUM(score) / COUNT(*) FROM players",
        "SELECT 100.0 * SUM(score) FILTER (WHERE games > 0) / COUNT(*) FROM players",
        "SELECT 'NaN'::numeric * COUNT(score) / COUNT(*) FROM players",
        "SELECT 100 * COALESCE(score, 0) / games FROM players",
    ] {
        let sql = format!("-- @law safe_division()\n{query}");
        let prepared = prepare_query(&sql, &schema, None)
            .unwrap_or_else(|err| panic!("{sql} failed with {err:?}"));
        assert_eq!(prepared.spec.laws[0].probes.len(), 1);
    }
}

#[test]
fn division_checks_do_not_drop_invalid_predicates_or_unrelated_counts() {
    let schema = parse_schema(PLAYERS);
    for expr in [
        "100.0 * COUNT(score) / COUNT(games)",
        "COUNT(*) FILTER (WHERE score > 0) / COUNT(games)",
        "COUNT(*) FILTER (WHERE score > 0) / COUNT(*) FILTER (WHERE games > 0)",
        "COUNT(*) FILTER (WHERE score / games > 0) / NULLIF(COUNT(*), 0)",
        "COUNT(*) FILTER (WHERE score) / NULLIF(COUNT(*), 0)",
        "COUNT(*) FILTER (WHERE 2147483647 + 1 > games) / COUNT(*)",
        "COUNT(CASE WHEN games - 1 > 0 THEN score END) / COUNT(*)",
        "COUNT(*) FILTER (WHERE -games > 0) / COUNT(*)",
        "COUNT(*) FILTER (WHERE amount::int > 0) / COUNT(*)",
        "COUNT(CASE WHEN amount::numeric(5, 2) > 0 THEN score END) / COUNT(*)",
        "COUNT(*) FILTER (WHERE missing > 0) / COUNT(*)",
        "COUNT(*) FILTER (WHERE COUNT(*) > 0) / COUNT(*)",
        "COUNT(*) FILTER (WHERE TRUE) OVER () / COUNT(*)",
        "COUNT(CASE WHEN games > 0 THEN missing END) / COUNT(*)",
        "COUNT(CASE WHEN 1 THEN games END) / COUNT(*)",
        "COUNT(CASE WHEN games > 0 THEN score END) / COUNT(games)",
        "COUNT(*) FILTER (WHERE games * 2 > 0) / COUNT(*)",
        "amount * COUNT(*) / COUNT(*)",
    ] {
        let sql = format!("-- @law safe_division()\nSELECT {expr} FROM players");
        assert!(prepare_query(&sql, &schema, None).is_err(), "{sql}");
    }
}

#[test]
fn division_checks_use_outer_join_nullability_for_the_count_divisor() {
    let schema = parse_schema("players(id int not null)");
    let query = |join| {
        format!(
            "-- @law safe_division()\nSELECT 100.0 * COUNT(p.id) / COUNT(q.id) \
         FROM players p {join} players q ON p.id = q.id"
        )
    };
    assert!(prepare_query(&query("JOIN"), &schema, None).is_ok());
    assert!(prepare_query(&query("LEFT JOIN"), &schema, None).is_err());
}

#[test]
fn division_operands_cannot_stand_in_for_the_quotient_in_value_laws() {
    let schema = parse_schema(PLAYERS);
    for laws in [
        "-- @law not_null(rate)",
        "-- @law safe_division()\n-- @law not_null(rate)",
        "-- @law unique(rate)\n-- @law safe_division()",
        "-- @law safe_division()\n-- @law on_empty(null)",
    ] {
        let sql = format!("{laws}\nSELECT score / NULLIF(games, 0) AS rate FROM players");
        assert!(prepare_query(&sql, &schema, None).is_err(), "{sql}");
    }
}
