use crate::common::{assert_where_rows, lower_ok, rows, where_predicate};

fn zone_schema(zone: &str) -> String {
    let events = "events(id int not null, event_day date, local_ts timestamp, instant timestamptz)";
    format!("[session]\ntime_zone = \"{zone}\"\n{events}")
}

/// Joins every indented `=> ` line onto the line above it as one more ` | ` cell.
fn join_wrapped_cells(table: &str) -> String {
    table.replace("\n  => ", " | ")
}

/// Splits `table` into the heading and the rows of each of its `## heading` sections.
pub(crate) fn split_sections(table: &str) -> Vec<(&str, &str)> {
    let sections = table.split("\n## ").skip(1);
    sections.map(|section| section.split_once('\n').expect("a `## heading` line")).collect()
}

/// Asserts the `condition | predicate` rows of every `## heading` section of `table` with
/// [`assert_where_rows`].
pub(crate) fn assert_where_sections(schema_toml: &str, select_from: &str, table: &str) {
    for (_, rows) in split_sections(table) {
        assert_where_rows(schema_toml, select_from, rows);
    }
}

/// Every `## name | zone` section holds `condition | predicate` rows for that session time zone;
/// a long predicate wraps onto an indented `=> ` line.
const ZONE_CASES: &str = "
## new_york_spring_forward_gap_doubles_converted_timestamps | America/New_York
local_ts < TIMESTAMPTZ '2026-03-08 07:30+00'
  => (local_ts < TIMESTAMP '2026-03-08 02:30:00') OR ((local_ts >= TIMESTAMP '2026-03-08 03:00:00') AND (local_ts < TIMESTAMP '2026-03-08 03:30:00'))
local_ts <= TIMESTAMPTZ '2026-03-08 07:30+00'
  => (local_ts <= TIMESTAMP '2026-03-08 02:30:00') OR ((local_ts >= TIMESTAMP '2026-03-08 03:00:00') AND (local_ts <= TIMESTAMP '2026-03-08 03:30:00'))
local_ts > TIMESTAMPTZ '2026-03-08 07:30+00'
  => ((local_ts > TIMESTAMP '2026-03-08 02:30:00') AND (local_ts < TIMESTAMP '2026-03-08 03:00:00')) OR (local_ts > TIMESTAMP '2026-03-08 03:30:00')
local_ts >= TIMESTAMPTZ '2026-03-08 07:30+00'
  => ((local_ts >= TIMESTAMP '2026-03-08 02:30:00') AND (local_ts < TIMESTAMP '2026-03-08 03:00:00')) OR (local_ts >= TIMESTAMP '2026-03-08 03:30:00')
local_ts = TIMESTAMPTZ '2026-03-08 07:30+00' | (local_ts = TIMESTAMP '2026-03-08 02:30:00') OR (local_ts = TIMESTAMP '2026-03-08 03:30:00')
local_ts <> TIMESTAMPTZ '2026-03-08 07:30+00' | (local_ts != TIMESTAMP '2026-03-08 02:30:00') AND (local_ts != TIMESTAMP '2026-03-08 03:30:00')
TIMESTAMPTZ '2026-03-08 07:30+00' > local_ts
  => (local_ts < TIMESTAMP '2026-03-08 02:30:00') OR ((local_ts >= TIMESTAMP '2026-03-08 03:00:00') AND (local_ts < TIMESTAMP '2026-03-08 03:30:00'))
TIMESTAMPTZ '2026-03-08 07:30+00' = local_ts | (local_ts = TIMESTAMP '2026-03-08 02:30:00') OR (local_ts = TIMESTAMP '2026-03-08 03:30:00')
local_ts = TIMESTAMPTZ '2026-03-08 07:00+00' | (local_ts = TIMESTAMP '2026-03-08 02:00:00') OR (local_ts = TIMESTAMP '2026-03-08 03:00:00')
local_ts < TIMESTAMPTZ '2026-03-08 07:00+00' | local_ts < TIMESTAMP '2026-03-08 02:00:00'
local_ts >= TIMESTAMPTZ '2026-03-08 07:00+00' | local_ts >= TIMESTAMP '2026-03-08 02:00:00'
local_ts = TIMESTAMPTZ '2026-03-08 07:59:59.999999+00'
  => (local_ts = TIMESTAMP '2026-03-08 02:59:59.999999') OR (local_ts = TIMESTAMP '2026-03-08 03:59:59.999999')
local_ts < TIMESTAMPTZ '2026-03-08 06:59:59.999999+00' | local_ts < TIMESTAMP '2026-03-08 01:59:59.999999'
local_ts < TIMESTAMPTZ '2026-03-08 08:00+00' | local_ts < TIMESTAMP '2026-03-08 04:00:00'
local_ts = TIMESTAMPTZ '2026-03-08 08:00+00' | local_ts = TIMESTAMP '2026-03-08 04:00:00'
local_ts > '2026-03-08 07:30+00'::timestamptz
  => ((local_ts > TIMESTAMP '2026-03-08 02:30:00') AND (local_ts < TIMESTAMP '2026-03-08 03:00:00')) OR (local_ts > TIMESTAMP '2026-03-08 03:30:00')
event_day = TIMESTAMPTZ '2026-03-08 05:00+00' | event_day = DATE '2026-03-08'
event_day < TIMESTAMPTZ '2026-03-08 07:30+00' | event_day <= DATE '2026-03-08'
## new_york_fall_back_fold_skips_the_first_repeated_hour | America/New_York
local_ts < TIMESTAMPTZ '2026-11-01 05:30+00' | local_ts < TIMESTAMP '2026-11-01 01:00:00'
local_ts <= TIMESTAMPTZ '2026-11-01 05:30+00' | local_ts < TIMESTAMP '2026-11-01 01:00:00'
local_ts > TIMESTAMPTZ '2026-11-01 05:30+00' | local_ts >= TIMESTAMP '2026-11-01 01:00:00'
local_ts >= TIMESTAMPTZ '2026-11-01 05:30+00' | local_ts >= TIMESTAMP '2026-11-01 01:00:00'
local_ts = TIMESTAMPTZ '2026-11-01 05:30+00' | local_ts < TIMESTAMP '-infinity'
local_ts <> TIMESTAMPTZ '2026-11-01 05:30+00' | local_ts >= TIMESTAMP '-infinity'
local_ts <= TIMESTAMPTZ '2026-11-01 05:00+00' | local_ts < TIMESTAMP '2026-11-01 01:00:00'
local_ts < TIMESTAMPTZ '2026-11-01 05:00+00' | local_ts < TIMESTAMP '2026-11-01 01:00:00'
local_ts > TIMESTAMPTZ '2026-11-01 05:59:59.999999+00' | local_ts >= TIMESTAMP '2026-11-01 01:00:00'
local_ts = TIMESTAMPTZ '2026-11-01 06:00+00' | local_ts = TIMESTAMP '2026-11-01 01:00:00'
local_ts < TIMESTAMPTZ '2026-11-01 06:30+00' | local_ts < TIMESTAMP '2026-11-01 01:30:00'
TIMESTAMPTZ '2026-11-01 05:30+00' <= local_ts | local_ts >= TIMESTAMP '2026-11-01 01:00:00'
event_day <= TIMESTAMPTZ '2026-11-01 05:30+00' | event_day <= DATE '2026-11-01'
## new_york_literal_casts_and_folded_literals | America/New_York
instant = TIMESTAMP '2026-03-08 02:30' | instant = TIMESTAMPTZ '2026-03-08 07:30:00+00'
instant = TIMESTAMP '2026-03-08 03:30' | instant = TIMESTAMPTZ '2026-03-08 07:30:00+00'
instant = TIMESTAMP '2026-11-01 01:30' | instant = TIMESTAMPTZ '2026-11-01 06:30:00+00'
instant >= DATE '2026-03-08' | instant >= TIMESTAMPTZ '2026-03-08 05:00:00+00'
instant > '2026-03-08 02:30' | instant > TIMESTAMPTZ '2026-03-08 07:30:00+00'
instant = TIMESTAMP '2026-03-08 02:30'::timestamptz | instant = TIMESTAMPTZ '2026-03-08 07:30:00+00'
local_ts = TIMESTAMPTZ '2026-03-08 07:30+00'::timestamp | local_ts = TIMESTAMP '2026-03-08 03:30:00'
local_ts = TIMESTAMPTZ '2026-11-01 05:30+00'::timestamp | local_ts = TIMESTAMP '2026-11-01 01:30:00'
event_day = TIMESTAMPTZ '2026-11-01 04:30+00'::date | event_day = DATE '2026-11-01'
instant = DATE '2026-11-01'::timestamptz | instant = TIMESTAMPTZ '2026-11-01 04:00:00+00'
instant > TIMESTAMP '4714-11-24 00:00:00 BC' | instant > TIMESTAMPTZ '4714-11-24 04:56:02+00 BC'
local_ts < TIMESTAMPTZ 'infinity' | local_ts < TIMESTAMP 'infinity'
event_day >= TIMESTAMPTZ '-infinity' | event_day >= DATE '-infinity'
local_ts > TIMESTAMPTZ '294276-12-31 23:00:00+00' | local_ts > TIMESTAMP '294276-12-31 18:00:00'
event_day > TIMESTAMPTZ '294276-12-31 23:00:00+00' | event_day >= DATE '294277-01-01'
## new_york_far_future_repeats_the_rules | America/New_York
local_ts = TIMESTAMPTZ '2100-03-14 07:30+00' | (local_ts = TIMESTAMP '2100-03-14 02:30:00') OR (local_ts = TIMESTAMP '2100-03-14 03:30:00')
local_ts < TIMESTAMPTZ '10000-03-12 07:30+00'
  => (local_ts < TIMESTAMP '10000-03-12 02:30:00') OR ((local_ts >= TIMESTAMP '10000-03-12 03:00:00') AND (local_ts < TIMESTAMP '10000-03-12 03:30:00'))
local_ts = TIMESTAMPTZ '294276-03-12 07:30+00' | (local_ts = TIMESTAMP '294276-03-12 02:30:00') OR (local_ts = TIMESTAMP '294276-03-12 03:30:00')
local_ts >= TIMESTAMPTZ '294276-11-05 05:30+00' | local_ts >= TIMESTAMP '294276-11-05 01:00:00'
instant = TIMESTAMP '294276-03-12 02:30' | instant = TIMESTAMPTZ '294276-03-12 07:30:00+00'
## new_york_between_and_ranges | America/New_York
local_ts BETWEEN TIMESTAMPTZ '2026-03-08 06:30+00' AND TIMESTAMPTZ '2026-03-08 07:30+00'
  => (local_ts >= TIMESTAMP '2026-03-08 01:30:00') AND ((local_ts <= TIMESTAMP '2026-03-08 02:30:00') OR ((local_ts >= TIMESTAMP '2026-03-08 03:00:00') AND (local_ts <= TIMESTAMP '2026-03-08 03:30:00')))
local_ts NOT BETWEEN TIMESTAMPTZ '2026-03-08 06:30+00' AND TIMESTAMPTZ '2026-03-08 07:30+00'
  => NOT ((local_ts >= TIMESTAMP '2026-03-08 01:30:00') AND ((local_ts <= TIMESTAMP '2026-03-08 02:30:00') OR ((local_ts >= TIMESTAMP '2026-03-08 03:00:00') AND (local_ts <= TIMESTAMP '2026-03-08 03:30:00'))))
local_ts BETWEEN TIMESTAMPTZ '2026-11-01 05:30+00' AND TIMESTAMPTZ '2026-11-01 06:30+00'
  => (local_ts >= TIMESTAMP '2026-11-01 01:00:00') AND (local_ts <= TIMESTAMP '2026-11-01 01:30:00')
instant BETWEEN '2026-03-08 02:30' AND '2026-11-01 01:30'
  => (instant >= TIMESTAMPTZ '2026-03-08 07:30:00+00') AND (instant <= TIMESTAMPTZ '2026-11-01 06:30:00+00')
instant BETWEEN TIMESTAMP '2026-03-08 02:30' AND DATE '2026-11-01'
  => (instant >= TIMESTAMPTZ '2026-03-08 07:30:00+00') AND (instant <= TIMESTAMPTZ '2026-11-01 04:00:00+00')
instant <@ tstzrange('2026-03-08 02:30', '2026-11-01 01:30')
  => (instant >= TIMESTAMPTZ '2026-03-08 07:30:00+00') AND (instant < TIMESTAMPTZ '2026-11-01 06:30:00+00')
instant <@ tstzrange(TIMESTAMP '2026-03-08 02:30', DATE '2026-11-02', '[]')
  => (instant >= TIMESTAMPTZ '2026-03-08 07:30:00+00') AND (instant <= TIMESTAMPTZ '2026-11-02 05:00:00+00')
instant <@ '[2026-03-08 02:00, 2026-03-08 03:00)'::tstzrange | instant < TIMESTAMPTZ '-infinity'
instant <@ '[2026-11-01 01:00, 2026-11-01 02:00)'::tstzrange
  => (instant >= TIMESTAMPTZ '2026-11-01 06:00:00+00') AND (instant < TIMESTAMPTZ '2026-11-01 07:00:00+00')
local_ts <@ tsrange('2026-03-08 02:00', '2026-03-08 03:00')
  => (local_ts >= TIMESTAMP '2026-03-08 02:00:00') AND (local_ts < TIMESTAMP '2026-03-08 03:00:00')
event_day <@ daterange('2026-03-08', '2026-11-01', '[]') | (event_day >= DATE '2026-03-08') AND (event_day < DATE '2026-11-02')
## sao_paulo_literals_and_comparisons_through_the_bundled_tzdb | America/Sao_Paulo
instant > '2026-11-01 00:00+00' | instant > TIMESTAMPTZ '2026-11-01 00:00:00+00'
instant > '2026-11-01 00:00' | instant > TIMESTAMPTZ '2026-11-01 03:00:00+00'
event_day < TIMESTAMPTZ '2026-11-01 00:00+00' | event_day <= DATE '2026-10-31'
## sao_paulo_midnight_transitions | America/Sao_Paulo
event_day = TIMESTAMPTZ '2018-11-04 03:00+00' | event_day = DATE '2018-11-04'
event_day <> TIMESTAMPTZ '2018-11-04 03:00+00' | event_day != DATE '2018-11-04'
event_day < TIMESTAMPTZ '2018-11-04 03:00+00' | event_day <= DATE '2018-11-03'
event_day >= TIMESTAMPTZ '2018-11-04 03:00+00' | event_day >= DATE '2018-11-04'
event_day > TIMESTAMPTZ '2018-11-04 02:30+00' | event_day >= DATE '2018-11-04'
event_day = TIMESTAMPTZ '2018-11-04 03:30+00' | event_day < DATE '-infinity'
local_ts = TIMESTAMPTZ '2018-11-04 03:30+00' | (local_ts = TIMESTAMP '2018-11-04 00:30:00') OR (local_ts = TIMESTAMP '2018-11-04 01:30:00')
local_ts < TIMESTAMPTZ '2018-11-04 03:30+00'
  => (local_ts < TIMESTAMP '2018-11-04 00:30:00') OR ((local_ts >= TIMESTAMP '2018-11-04 01:00:00') AND (local_ts < TIMESTAMP '2018-11-04 01:30:00'))
local_ts < TIMESTAMPTZ '2019-02-17 01:30+00' | local_ts < TIMESTAMP '2019-02-16 23:00:00'
local_ts >= TIMESTAMPTZ '2019-02-17 01:30+00' | local_ts >= TIMESTAMP '2019-02-16 23:00:00'
event_day = TIMESTAMPTZ '2019-02-17 03:00+00' | event_day = DATE '2019-02-17'
instant = TIMESTAMP '2018-11-04 00:30' | instant = TIMESTAMPTZ '2018-11-04 03:30:00+00'
instant >= DATE '2018-11-04' | instant >= TIMESTAMPTZ '2018-11-04 03:00:00+00'
instant = TIMESTAMP '2019-02-16 23:30' | instant = TIMESTAMPTZ '2019-02-17 02:30:00+00'
event_day BETWEEN TIMESTAMPTZ '2018-11-03 12:00+00' AND TIMESTAMPTZ '2018-11-04 03:00+00'
  => (event_day >= DATE '2018-11-04') AND (event_day <= DATE '2018-11-04')
instant <@ '[2018-11-04, 2018-11-05)'::tstzrange
  => (instant >= TIMESTAMPTZ '2018-11-04 03:00:00+00') AND (instant < TIMESTAMPTZ '2018-11-05 02:00:00+00')
instant <@ tstzrange(DATE '2018-11-04', DATE '2018-11-05')
  => (instant >= TIMESTAMPTZ '2018-11-04 03:00:00+00') AND (instant < TIMESTAMPTZ '2018-11-05 02:00:00+00')
## apia_skips_a_whole_day | Pacific/Apia
event_day = TIMESTAMPTZ '2011-12-30 10:00+00' | (event_day >= DATE '2011-12-30') AND (event_day <= DATE '2011-12-31')
event_day <> TIMESTAMPTZ '2011-12-30 10:00+00' | (event_day <= DATE '2011-12-29') OR (event_day >= DATE '2012-01-01')
event_day < TIMESTAMPTZ '2011-12-30 10:00+00' | event_day <= DATE '2011-12-29'
event_day <= TIMESTAMPTZ '2011-12-30 10:00+00' | event_day <= DATE '2011-12-31'
event_day > TIMESTAMPTZ '2011-12-30 10:00+00' | event_day > DATE '2011-12-31'
event_day >= TIMESTAMPTZ '2011-12-30 10:00+00' | event_day >= DATE '2011-12-30'
event_day > TIMESTAMPTZ '2011-12-30 09:00+00' | event_day >= DATE '2011-12-30'
local_ts = TIMESTAMPTZ '2011-12-30 10:00+00' | (local_ts = TIMESTAMP '2011-12-30 00:00:00') OR (local_ts = TIMESTAMP '2011-12-31 00:00:00')
local_ts = TIMESTAMPTZ '2011-12-30 12:00+00' | (local_ts = TIMESTAMP '2011-12-30 02:00:00') OR (local_ts = TIMESTAMP '2011-12-31 02:00:00')
local_ts < TIMESTAMPTZ '2011-12-30 22:00+00'
  => (local_ts < TIMESTAMP '2011-12-30 12:00:00') OR ((local_ts >= TIMESTAMP '2011-12-31 00:00:00') AND (local_ts < TIMESTAMP '2011-12-31 12:00:00'))
local_ts > TIMESTAMPTZ '2011-12-30 22:00+00'
  => ((local_ts > TIMESTAMP '2011-12-30 12:00:00') AND (local_ts < TIMESTAMP '2011-12-31 00:00:00')) OR (local_ts > TIMESTAMP '2011-12-31 12:00:00')
instant = TIMESTAMP '2011-12-30 12:00' | instant = TIMESTAMPTZ '2011-12-30 22:00:00+00'
instant = DATE '2011-12-30' | instant = TIMESTAMPTZ '2011-12-30 10:00:00+00'
local_ts = TIMESTAMPTZ '2011-12-30 10:00+00'::timestamp | local_ts = TIMESTAMP '2011-12-31 00:00:00'
event_day = TIMESTAMPTZ '2011-12-30 10:00+00'::date | event_day = DATE '2011-12-31'
## lord_howe_half_hour_transitions | Australia/Lord_Howe
local_ts <= TIMESTAMPTZ '2026-10-03 15:45+00'
  => (local_ts <= TIMESTAMP '2026-10-04 02:15:00') OR ((local_ts >= TIMESTAMP '2026-10-04 02:30:00') AND (local_ts <= TIMESTAMP '2026-10-04 02:45:00'))
local_ts > TIMESTAMPTZ '2026-10-03 15:45+00'
  => ((local_ts > TIMESTAMP '2026-10-04 02:15:00') AND (local_ts < TIMESTAMP '2026-10-04 02:30:00')) OR (local_ts > TIMESTAMP '2026-10-04 02:45:00')
local_ts < TIMESTAMPTZ '2026-04-04 14:45+00' | local_ts < TIMESTAMP '2026-04-05 01:30:00'
instant = TIMESTAMP '2026-10-04 02:15' | instant = TIMESTAMPTZ '2026-10-03 15:45:00+00'
instant = TIMESTAMP '2026-04-05 01:45' | instant = TIMESTAMPTZ '2026-04-04 15:15:00+00'
## kathmandu_quarter_hour_skip_at_midnight | Asia/Kathmandu
event_day = TIMESTAMPTZ '1985-12-31 18:30+00' | event_day = DATE '1986-01-01'
local_ts = TIMESTAMPTZ '1985-12-31 18:35+00' | (local_ts = TIMESTAMP '1986-01-01 00:05:00') OR (local_ts = TIMESTAMP '1986-01-01 00:20:00')
local_ts >= TIMESTAMPTZ '1985-12-31 18:35+00'
  => ((local_ts >= TIMESTAMP '1986-01-01 00:05:00') AND (local_ts < TIMESTAMP '1986-01-01 00:15:00')) OR (local_ts >= TIMESTAMP '1986-01-01 00:20:00')
instant = DATE '1986-01-01' | instant = TIMESTAMPTZ '1985-12-31 18:30:00+00'
## santiago_midnight_transitions | America/Santiago
event_day = TIMESTAMPTZ '2026-09-06 04:00+00' | event_day = DATE '2026-09-06'
event_day < TIMESTAMPTZ '2026-09-06 04:00+00' | event_day <= DATE '2026-09-05'
local_ts > TIMESTAMPTZ '2026-09-06 04:30+00'
  => ((local_ts > TIMESTAMP '2026-09-06 00:30:00') AND (local_ts < TIMESTAMP '2026-09-06 01:00:00')) OR (local_ts > TIMESTAMP '2026-09-06 01:30:00')
local_ts < TIMESTAMPTZ '2026-04-05 02:30+00' | local_ts < TIMESTAMP '2026-04-04 23:00:00'
instant = DATE '2026-09-06' | instant = TIMESTAMPTZ '2026-09-06 04:00:00+00'
## posix_zone_a_week_west_of_utc | UTC+167
event_day = TIMESTAMPTZ '2026-01-07 23:00+00' | event_day = DATE '2026-01-01'
event_day < TIMESTAMPTZ '2026-01-07 23:00+00' | event_day < DATE '2026-01-01'
event_day >= TIMESTAMPTZ '2026-01-07 22:59+00' | event_day >= DATE '2026-01-01'
event_day > TIMESTAMPTZ '2026-01-07 23:00+00' | event_day > DATE '2026-01-01'
local_ts = TIMESTAMPTZ '2026-01-07 23:00+00' | local_ts = TIMESTAMP '2026-01-01 00:00:00'
instant = DATE '2026-01-01' | instant = TIMESTAMPTZ '2026-01-07 23:00:00+00'
instant = TIMESTAMP '2026-01-01 12:00' | instant = TIMESTAMPTZ '2026-01-08 11:00:00+00'
## dublin_negative_dst | Europe/Dublin
local_ts > TIMESTAMPTZ '2026-10-25 00:30+00' | local_ts >= TIMESTAMP '2026-10-25 01:00:00'
local_ts = TIMESTAMPTZ '2026-03-29 01:30+00' | (local_ts = TIMESTAMP '2026-03-29 01:30:00') OR (local_ts = TIMESTAMP '2026-03-29 02:30:00')
instant = TIMESTAMP '2026-03-29 01:30' | instant = TIMESTAMPTZ '2026-03-29 01:30:00+00'
";

#[test]
fn where_predicates_follow_each_named_zone() {
    for (header, table) in split_sections(ZONE_CASES) {
        let (_, zone) = header.split_once(" | ").expect("a `## name | zone` header");
        for [condition, expected] in rows(&join_wrapped_cells(table)) {
            let predicate = where_predicate(&zone_schema(zone), "SELECT id FROM events", condition);
            assert_eq!(predicate, expected, "{header}: `{condition}`");
        }
    }
}

#[test]
fn infinities_need_no_offset_from_a_named_session_zone() {
    let condition = "instant = DATE 'infinity'::timestamptz \
                     AND event_day = TIMESTAMPTZ '-infinity'::date \
                     AND instant > TIMESTAMPTZ '-infinity'::timestamp \
                     AND event_day < TIMESTAMPTZ 'infinity' \
                     AND instant > DATE '-infinity'";
    let predicate = |zone| where_predicate(&zone_schema(zone), "SELECT id FROM events", condition);
    assert_eq!(predicate("America/Sao_Paulo"), predicate("UTC"));
}

/// Each `zone | condition` row wraps onto an indented `=> ` line holding the same condition with
/// its list expanded into comparisons.
const IN_LISTS: &str = "
America/New_York | event_day NOT IN ('2026-11-01 12:00', TIMESTAMP '2026-11-05')
  => NOT (event_day = TIMESTAMP '2026-11-01 12:00' OR event_day = TIMESTAMP '2026-11-05')
America/New_York | local_ts IN (TIMESTAMP '2026-03-08 02:30', TIMESTAMPTZ '2026-06-01 00:00+00')
  => local_ts = TIMESTAMPTZ '2026-03-08 07:30+00' OR local_ts = TIMESTAMPTZ '2026-06-01 00:00+00'
Pacific/Apia | event_day IN (DATE '2011-12-30', TIMESTAMPTZ '2020-01-01 00:00+00')
  => event_day = TIMESTAMPTZ '2011-12-30 10:00+00' OR event_day = TIMESTAMPTZ '2020-01-01 00:00+00'
";

#[test]
fn in_list_converts_constants_to_a_common_type_before_comparing() {
    for [zone, membership, expanded] in rows(&join_wrapped_cells(IN_LISTS)) {
        let query = |condition: &str| {
            lower_ok(&zone_schema(zone), &format!("SELECT id FROM events WHERE {condition}"))
        };
        assert_eq!(query(membership), query(expanded));
    }
}
