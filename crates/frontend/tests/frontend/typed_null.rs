use sqlws_frontend::{CastType, FrontendError, RangeError, RangeType, TemporalError};
use sqlws_ir::{IrError, SqlType, TypeContext};

use crate::common::{columns, ir_source, lower_err, lower_ok, plan_report, rows, span_text};
use crate::temporal_lowering::{assert_range_error, assert_unsupported_span, assert_where_rows};

const EVENTS: &str = "
[session]
time_zone = \"+05:00\"
events(id int not null, label text, flag bool, event_day date, local_ts timestamp, instant timestamptz)
";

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

const CASTS_TO_EVERY_MODELED_TYPE: &str = "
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
";

const NESTED_CASTS: &str = "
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
";

const UNTYPED_LITERALS_AND_OTHER_TEMPORAL_OPERANDS: &str = "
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
";

const BETWEEN_BOUNDS: &str = "
event_day BETWEEN NULL::date AND '2026-11-08' | (event_day >= NULL::DATE) AND (event_day <= DATE '2026-11-08')
NULL::date BETWEEN '2026-11-01' AND '2026-11-08' | (NULL::DATE >= DATE '2026-11-01') AND (NULL::DATE <= DATE '2026-11-08')
instant BETWEEN NULL::date AND '2026-11-08' | (instant >= NULL::TIMESTAMPTZ) AND (instant <= TIMESTAMPTZ '2026-11-07 19:00:00+00')
local_ts NOT BETWEEN NULL::timestamptz AND DATE '2026-11-08' | NOT ((local_ts >= NULL::TIMESTAMP) AND (local_ts <= TIMESTAMP '2026-11-08 00:00:00'))
'2026-11-03' BETWEEN NULL::date AND event_day | (DATE '2026-11-03' >= NULL::DATE) AND (DATE '2026-11-03' <= event_day)
id BETWEEN NULL::bigint AND 5 | (id >= NULL::INT) AND (id <= 5)
";

const RANGE_BOUNDS_AND_ELEMENTS: &str = "
event_day <@ daterange(NULL::date, '2026-11-08') | event_day < DATE '2026-11-08'
event_day <@ daterange(NULL::date, NULL::date) | event_day >= DATE '-infinity'
instant <@ tstzrange(NULL::date, '2026-11-08') | instant < TIMESTAMPTZ '2026-11-07 19:00:00+00'
instant <@ tstzrange('2026-11-01', NULL::timestamp, '[]') | instant >= TIMESTAMPTZ '2026-10-31 19:00:00+00'
local_ts <@ tsrange(NULL::date, NULL) | local_ts >= TIMESTAMP '-infinity'
NULL::date <@ daterange('2026-11-01', '2026-11-08') | (NULL::DATE >= DATE '2026-11-01') AND (NULL::DATE < DATE '2026-11-08')
tsrange(NULL, NULL) @> NULL::timestamp | NULL::TIMESTAMP >= TIMESTAMP '-infinity'
";

#[test]
fn typed_null_where_conditions_lower_like_postgres() {
    let tables = [
        CASTS_TO_EVERY_MODELED_TYPE,
        NESTED_CASTS,
        UNTYPED_LITERALS_AND_OTHER_TEMPORAL_OPERANDS,
        BETWEEN_BOUNDS,
        RANGE_BOUNDS_AND_ELEMENTS,
    ];
    for table in tables {
        assert_where_rows(EVENTS, "SELECT id FROM events", table);
    }
}

const SELECT_LISTS: [&str; 2] = [
    "SELECT NULL::date AS d, CAST(NULL AS timestamp(3)) AS ts, NULL::timestamptz AS tz, \
     NULL::int AS i, NULL::bigint AS b, NULL::bool AS f, NULL::text AS t, \
     NULL::varchar(5) AS v, NULL AS u, NULL::date::timestamptz AS nested, \
     NULL::text::date AS from_text, NULL::date = '2026-11-01' AS compared \
     FROM events",
    "SELECT event_day, NULL::date AS no_day, COUNT(*) AS n FROM events GROUP BY event_day",
];

#[test]
fn snapshot_typed_null_select_lists() {
    insta::assert_snapshot!(plan_report(EVENTS, &SELECT_LISTS));
}

#[test]
fn every_type_spelling_projects_its_sql_type() {
    let lowered = lower_ok(
        EVENTS,
        "SELECT NULL::int2 AS a, NULL::int4 AS b, NULL::int8 AS c, NULL::int AS d, \
         NULL::bool AS e, NULL::character varying AS f, NULL::character varying(3) AS g, \
         NULL::timestamp without time zone AS h, NULL::timestamp with time zone AS i, \
         NULL::timestamptz(0) AS j, NULL::timestamp(7) AS k, \
         CAST(NULL AS varchar(10485760)) AS l, NULL::numeric AS m, NULL::decimal AS n, \
         NULL::dec(3) AS o, NULL::numeric(5,2) AS p FROM events",
    );
    assert_eq!(
        columns(&lowered.output_schema.columns),
        "a int, b int, c int, d int, e bool, f text, g text, h timestamp, i timestamptz, \
         j timestamptz, k timestamp, l text, m numeric, n numeric, o numeric, p numeric"
    );
}

fn assert_null_cast(source: (&str, CastType), target: (&str, CastType), postgres: Postgres16) {
    let ((source_name, source_type), (target_name, target_type)) = (source, target);
    let sql = format!("SELECT NULL::{source_name}::{target_name} AS v FROM events");
    let from = source_type.sql_type();
    if from == SqlType::Int && target_type == CastType::Bool {
        assert_unsupported_span(EVENTS, &sql, "NULL");
        return;
    }
    match postgres {
        Postgres16::Casts => {
            let ty = target_type.sql_type().to_string().to_lowercase();
            let lowered = lower_ok(EVENTS, &sql);
            assert_eq!(columns(&lowered.output_schema.columns), format!("v {ty}"), "`{sql}`");
        }
        Postgres16::CannotCast => {
            let err = lower_err(EVENTS, &sql);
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

const INVALID_NULL_CASTS: &str = "
SELECT id FROM events WHERE event_day = NULL::int::date | cannot cast type INT to DATE
SELECT id FROM events WHERE id = CAST(CAST(NULL AS boolean) AS bigint) | cannot cast type BOOL to BIGINT
SELECT NULL::timestamptz::int2 AS n FROM events | cannot cast type TIMESTAMPTZ to SMALLINT
SELECT id FROM events WHERE (NULL::date)::boolean | cannot cast type DATE to BOOL
SELECT id FROM events WHERE instant = NULL::bool::timestamptz | cannot cast type BOOL to TIMESTAMPTZ
SELECT NULL::bool::numeric AS n FROM events | cannot cast type BOOL to NUMERIC
SELECT NULL::date::numeric(5,2) AS n FROM events | cannot cast type DATE to NUMERIC
SELECT NULL::numeric::boolean AS f FROM events | cannot cast type NUMERIC to BOOL
";

#[test]
fn invalid_casts_of_typed_null_report_postgres_errors_and_spans() {
    for [sql, message] in rows(INVALID_NULL_CASTS) {
        let err = lower_err(EVENTS, sql);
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
        assert_unsupported_span(EVENTS, sql, spanned);
    }
}

#[test]
fn integer_to_boolean_is_unsupported_because_int_has_no_width() {
    let err = lower_err(EVENTS, "SELECT NULL::integer::boolean AS f FROM events");
    assert_eq!(
        err.to_string(),
        "unsupported SQL construct: cast of INT to BOOL (PostgreSQL casts only a 4-byte integer \
         to boolean, and sqlws INT does not keep the width)"
    );
    let err = lower_err(EVENTS, "SELECT NULL::real AS n FROM events");
    assert_eq!(err.to_string(), "unsupported SQL construct: cast to REAL");
}

#[test]
fn typed_null_reads_untyped_literals_and_reports_their_errors() {
    use SqlType::{Date, Timestamp};
    let cases = [
        ("NULL::date = 'garbage'", "'garbage'", Date),
        ("NULL::timestamp(3) < 'not a time'", "'not a time'", Timestamp),
        ("NULL::date BETWEEN '2026-11-01' AND 'bogus'", "'bogus'", Date),
    ];
    for (condition, literal, ty) in cases {
        let sql = format!("SELECT id FROM events WHERE {condition}");
        let err = lower_err(EVENTS, &sql);
        let FrontendError::InvalidTemporalLiteral { source, .. } = &err else {
            panic!("expected InvalidTemporalLiteral for `{sql}`, got {err:?}");
        };
        let input = literal.trim_matches('\'').into();
        assert_eq!(source, &TemporalError::InvalidSyntax { ty, input });
        assert_eq!(span_text(&sql, &err), literal, "`{sql}`");
    }
}

#[test]
fn typed_null_type_mismatches_are_ir_errors_spanning_the_select() {
    use SqlType::{Bool, Date, Int, Text};
    let mismatch = |expected, actual, context| IrError::TypeMismatch { expected, actual, context };
    let equal = |expected, actual| mismatch(expected, actual, TypeContext::EqualityComparison);
    let ordering = |expected, actual| mismatch(expected, actual, TypeContext::OrderingComparison);
    let cases = [
        ("SELECT id FROM events WHERE NULL::int = label", equal(Int, Text)),
        ("SELECT id FROM events WHERE label = NULL::date", equal(Text, Date)),
        ("SELECT id FROM events WHERE NULL::text = event_day", equal(Text, Date)),
        ("SELECT id FROM events WHERE id = NULL::bool", equal(Int, Bool)),
        ("SELECT id FROM events WHERE id BETWEEN NULL::date AND 5", ordering(Int, Date)),
        ("SELECT id FROM events WHERE NULL::int", IrError::PredicateNotBool { actual: Int }),
        ("SELECT NULL::int = label AS same FROM events", equal(Int, Text)),
    ];
    for (sql, expected) in cases {
        let err = lower_err(EVENTS, sql);
        assert_eq!(ir_source(&err), &expected, "`{sql}`");
        let spanned = span_text(sql, &err);
        assert!(spanned.starts_with("SELECT ") && sql.starts_with(spanned), "`{sql}`: {spanned}");
    }
}

#[test]
fn typed_null_range_arguments_follow_postgres_function_resolution() {
    use RangeType::{DateRange, TsRange, TstzRange};
    use SqlType::{Bool, Date, Int, Text, Timestamp, TimestampTz};
    let bound = |range, bound| RangeError::BoundType { range, bound };
    let element = |range, element| RangeError::ElementType { range, element };
    let cases = [
        ("event_day <@ daterange(NULL::timestamp, NULL)", bound(DateRange, Timestamp)),
        ("local_ts <@ tsrange(NULL::timestamptz, NULL)", bound(TsRange, TimestampTz)),
        ("event_day <@ daterange(NULL::int, NULL)", bound(DateRange, Int)),
        ("event_day <@ daterange(NULL::text, NULL)", bound(DateRange, Text)),
        ("event_day <@ daterange('2026-11-01', NULL::bool)", bound(DateRange, Bool)),
        ("event_day <@ daterange('2026-11-01', NULL, NULL::text)", RangeError::NullBoundFlags),
        ("event_day <@ daterange('2026-11-01', NULL, NULL::varchar)", RangeError::NullBoundFlags),
        ("NULL::timestamp <@ daterange('2026-11-01', '2026-11-08')", element(DateRange, Timestamp)),
        ("NULL::date <@ tstzrange('2026-11-01', '2026-11-08')", element(TstzRange, Date)),
        ("NULL::int <@ daterange('2026-11-01', NULL)", element(DateRange, Int)),
    ];
    for (condition, expected) in cases {
        assert_range_error(EVENTS, condition, &expected, "NULL");
    }
}
