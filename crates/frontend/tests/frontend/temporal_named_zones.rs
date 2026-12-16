use crate::common::{lower_ok, where_report};

const EVENTS_TABLE_TOML: &str = r#"
[[tables]]
name = "events"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "event_day", type = "date" },
  { name = "local_ts", type = "timestamp" },
  { name = "instant", type = "timestamptz" },
]
"#;

fn zone_schema(zone: &str) -> String {
    format!("[session]\ntime_zone = \"{zone}\"\n{EVENTS_TABLE_TOML}")
}

const ZONE_CASES: [(&str, &str, &[&str]); 12] = [
    (
        "new_york_spring_forward_gap_doubles_converted_timestamps",
        "America/New_York",
        &[
            "local_ts < TIMESTAMPTZ '2026-03-08 07:30+00'",
            "local_ts <= TIMESTAMPTZ '2026-03-08 07:30+00'",
            "local_ts > TIMESTAMPTZ '2026-03-08 07:30+00'",
            "local_ts >= TIMESTAMPTZ '2026-03-08 07:30+00'",
            "local_ts = TIMESTAMPTZ '2026-03-08 07:30+00'",
            "local_ts <> TIMESTAMPTZ '2026-03-08 07:30+00'",
            "TIMESTAMPTZ '2026-03-08 07:30+00' > local_ts",
            "TIMESTAMPTZ '2026-03-08 07:30+00' = local_ts",
            "local_ts = TIMESTAMPTZ '2026-03-08 07:00+00'",
            "local_ts < TIMESTAMPTZ '2026-03-08 07:00+00'",
            "local_ts >= TIMESTAMPTZ '2026-03-08 07:00+00'",
            "local_ts = TIMESTAMPTZ '2026-03-08 07:59:59.999999+00'",
            "local_ts < TIMESTAMPTZ '2026-03-08 06:59:59.999999+00'",
            "local_ts < TIMESTAMPTZ '2026-03-08 08:00+00'",
            "local_ts = TIMESTAMPTZ '2026-03-08 08:00+00'",
            "local_ts > '2026-03-08 07:30+00'::timestamptz",
            "event_day = TIMESTAMPTZ '2026-03-08 05:00+00'",
            "event_day < TIMESTAMPTZ '2026-03-08 07:30+00'",
        ],
    ),
    (
        "new_york_fall_back_fold_skips_the_first_repeated_hour",
        "America/New_York",
        &[
            "local_ts < TIMESTAMPTZ '2026-11-01 05:30+00'",
            "local_ts <= TIMESTAMPTZ '2026-11-01 05:30+00'",
            "local_ts > TIMESTAMPTZ '2026-11-01 05:30+00'",
            "local_ts >= TIMESTAMPTZ '2026-11-01 05:30+00'",
            "local_ts = TIMESTAMPTZ '2026-11-01 05:30+00'",
            "local_ts <> TIMESTAMPTZ '2026-11-01 05:30+00'",
            "local_ts <= TIMESTAMPTZ '2026-11-01 05:00+00'",
            "local_ts < TIMESTAMPTZ '2026-11-01 05:00+00'",
            "local_ts > TIMESTAMPTZ '2026-11-01 05:59:59.999999+00'",
            "local_ts = TIMESTAMPTZ '2026-11-01 06:00+00'",
            "local_ts < TIMESTAMPTZ '2026-11-01 06:30+00'",
            "TIMESTAMPTZ '2026-11-01 05:30+00' <= local_ts",
            "event_day <= TIMESTAMPTZ '2026-11-01 05:30+00'",
        ],
    ),
    (
        "new_york_literal_casts_and_folded_literals",
        "America/New_York",
        &[
            "instant = TIMESTAMP '2026-03-08 02:30'",
            "instant = TIMESTAMP '2026-03-08 03:30'",
            "instant = TIMESTAMP '2026-11-01 01:30'",
            "instant >= DATE '2026-03-08'",
            "instant > '2026-03-08 02:30'",
            "instant = TIMESTAMP '2026-03-08 02:30'::timestamptz",
            "local_ts = TIMESTAMPTZ '2026-03-08 07:30+00'::timestamp",
            "local_ts = TIMESTAMPTZ '2026-11-01 05:30+00'::timestamp",
            "event_day = TIMESTAMPTZ '2026-11-01 04:30+00'::date",
            "instant = DATE '2026-11-01'::timestamptz",
            "instant > TIMESTAMP '4714-11-24 00:00:00 BC'",
            "local_ts < TIMESTAMPTZ 'infinity'",
            "event_day >= TIMESTAMPTZ '-infinity'",
            "local_ts > TIMESTAMPTZ '294276-12-31 23:00:00+00'",
            "event_day > TIMESTAMPTZ '294276-12-31 23:00:00+00'",
        ],
    ),
    (
        "new_york_far_future_repeats_the_rules",
        "America/New_York",
        &[
            "local_ts = TIMESTAMPTZ '2100-03-14 07:30+00'",
            "local_ts < TIMESTAMPTZ '10000-03-12 07:30+00'",
            "local_ts = TIMESTAMPTZ '294276-03-12 07:30+00'",
            "local_ts >= TIMESTAMPTZ '294276-11-05 05:30+00'",
            "instant = TIMESTAMP '294276-03-12 02:30'",
        ],
    ),
    (
        "new_york_between_and_ranges",
        "America/New_York",
        &[
            "local_ts BETWEEN TIMESTAMPTZ '2026-03-08 06:30+00' AND TIMESTAMPTZ '2026-03-08 07:30+00'",
            "local_ts NOT BETWEEN TIMESTAMPTZ '2026-03-08 06:30+00' AND TIMESTAMPTZ '2026-03-08 07:30+00'",
            "local_ts BETWEEN TIMESTAMPTZ '2026-11-01 05:30+00' AND TIMESTAMPTZ '2026-11-01 06:30+00'",
            "instant BETWEEN '2026-03-08 02:30' AND '2026-11-01 01:30'",
            "instant BETWEEN TIMESTAMP '2026-03-08 02:30' AND DATE '2026-11-01'",
            "instant <@ tstzrange('2026-03-08 02:30', '2026-11-01 01:30')",
            "instant <@ tstzrange(TIMESTAMP '2026-03-08 02:30', DATE '2026-11-02', '[]')",
            "instant <@ '[2026-03-08 02:00, 2026-03-08 03:00)'::tstzrange",
            "instant <@ '[2026-11-01 01:00, 2026-11-01 02:00)'::tstzrange",
            "local_ts <@ tsrange('2026-03-08 02:00', '2026-03-08 03:00')",
            "event_day <@ daterange('2026-03-08', '2026-11-01', '[]')",
        ],
    ),
    (
        "sao_paulo_midnight_transitions",
        "America/Sao_Paulo",
        &[
            "event_day = TIMESTAMPTZ '2018-11-04 03:00+00'",
            "event_day <> TIMESTAMPTZ '2018-11-04 03:00+00'",
            "event_day < TIMESTAMPTZ '2018-11-04 03:00+00'",
            "event_day >= TIMESTAMPTZ '2018-11-04 03:00+00'",
            "event_day > TIMESTAMPTZ '2018-11-04 02:30+00'",
            "event_day = TIMESTAMPTZ '2018-11-04 03:30+00'",
            "local_ts = TIMESTAMPTZ '2018-11-04 03:30+00'",
            "local_ts < TIMESTAMPTZ '2018-11-04 03:30+00'",
            "local_ts < TIMESTAMPTZ '2019-02-17 01:30+00'",
            "local_ts >= TIMESTAMPTZ '2019-02-17 01:30+00'",
            "event_day = TIMESTAMPTZ '2019-02-17 03:00+00'",
            "instant = TIMESTAMP '2018-11-04 00:30'",
            "instant >= DATE '2018-11-04'",
            "instant = TIMESTAMP '2019-02-16 23:30'",
            "event_day BETWEEN TIMESTAMPTZ '2018-11-03 12:00+00' AND TIMESTAMPTZ '2018-11-04 03:00+00'",
            "instant <@ '[2018-11-04, 2018-11-05)'::tstzrange",
            "instant <@ tstzrange(DATE '2018-11-04', DATE '2018-11-05')",
        ],
    ),
    (
        "apia_skips_a_whole_day",
        "Pacific/Apia",
        &[
            "event_day = TIMESTAMPTZ '2011-12-30 10:00+00'",
            "event_day <> TIMESTAMPTZ '2011-12-30 10:00+00'",
            "event_day < TIMESTAMPTZ '2011-12-30 10:00+00'",
            "event_day <= TIMESTAMPTZ '2011-12-30 10:00+00'",
            "event_day > TIMESTAMPTZ '2011-12-30 10:00+00'",
            "event_day >= TIMESTAMPTZ '2011-12-30 10:00+00'",
            "event_day > TIMESTAMPTZ '2011-12-30 09:00+00'",
            "local_ts = TIMESTAMPTZ '2011-12-30 10:00+00'",
            "local_ts = TIMESTAMPTZ '2011-12-30 12:00+00'",
            "local_ts < TIMESTAMPTZ '2011-12-30 22:00+00'",
            "local_ts > TIMESTAMPTZ '2011-12-30 22:00+00'",
            "instant = TIMESTAMP '2011-12-30 12:00'",
            "instant = DATE '2011-12-30'",
            "local_ts = TIMESTAMPTZ '2011-12-30 10:00+00'::timestamp",
            "event_day = TIMESTAMPTZ '2011-12-30 10:00+00'::date",
        ],
    ),
    (
        "lord_howe_half_hour_transitions",
        "Australia/Lord_Howe",
        &[
            "local_ts <= TIMESTAMPTZ '2026-10-03 15:45+00'",
            "local_ts > TIMESTAMPTZ '2026-10-03 15:45+00'",
            "local_ts < TIMESTAMPTZ '2026-04-04 14:45+00'",
            "instant = TIMESTAMP '2026-10-04 02:15'",
            "instant = TIMESTAMP '2026-04-05 01:45'",
        ],
    ),
    (
        "kathmandu_quarter_hour_skip_at_midnight",
        "Asia/Kathmandu",
        &[
            "event_day = TIMESTAMPTZ '1985-12-31 18:30+00'",
            "local_ts = TIMESTAMPTZ '1985-12-31 18:35+00'",
            "local_ts >= TIMESTAMPTZ '1985-12-31 18:35+00'",
            "instant = DATE '1986-01-01'",
        ],
    ),
    (
        "santiago_midnight_transitions",
        "America/Santiago",
        &[
            "event_day = TIMESTAMPTZ '2026-09-06 04:00+00'",
            "event_day < TIMESTAMPTZ '2026-09-06 04:00+00'",
            "local_ts > TIMESTAMPTZ '2026-09-06 04:30+00'",
            "local_ts < TIMESTAMPTZ '2026-04-05 02:30+00'",
            "instant = DATE '2026-09-06'",
        ],
    ),
    (
        "posix_zone_a_week_west_of_utc",
        "UTC+167",
        &[
            "event_day = TIMESTAMPTZ '2026-01-07 23:00+00'",
            "event_day < TIMESTAMPTZ '2026-01-07 23:00+00'",
            "event_day >= TIMESTAMPTZ '2026-01-07 22:59+00'",
            "event_day > TIMESTAMPTZ '2026-01-07 23:00+00'",
            "local_ts = TIMESTAMPTZ '2026-01-07 23:00+00'",
            "instant = DATE '2026-01-01'",
            "instant = TIMESTAMP '2026-01-01 12:00'",
        ],
    ),
    (
        "dublin_negative_dst",
        "Europe/Dublin",
        &[
            "local_ts > TIMESTAMPTZ '2026-10-25 00:30+00'",
            "local_ts = TIMESTAMPTZ '2026-03-29 01:30+00'",
            "instant = TIMESTAMP '2026-03-29 01:30'",
        ],
    ),
];

#[test]
fn snapshot_where_predicates_in_each_named_zone() {
    for (name, zone, conditions) in ZONE_CASES {
        let report = where_report(&zone_schema(zone), "SELECT id FROM events", conditions);
        let session = format!("[session] time_zone = \"{zone}\"\n");
        insta::assert_snapshot!(format!("snapshot_{name}"), session + &report);
    }
}

#[test]
fn in_list_converts_constants_to_a_common_type_before_comparing() {
    for (zone, membership, expanded) in [
        (
            "America/New_York",
            "event_day NOT IN ('2026-11-01 12:00', TIMESTAMP '2026-11-05')",
            "NOT (event_day = TIMESTAMP '2026-11-01 12:00' OR event_day = TIMESTAMP '2026-11-05')",
        ),
        (
            "America/New_York",
            "local_ts IN (TIMESTAMP '2026-03-08 02:30', TIMESTAMPTZ '2026-06-01 00:00+00')",
            "local_ts = TIMESTAMPTZ '2026-03-08 07:30+00' OR local_ts = TIMESTAMPTZ '2026-06-01 00:00+00'",
        ),
        (
            "Pacific/Apia",
            "event_day IN (DATE '2011-12-30', TIMESTAMPTZ '2020-01-01 00:00+00')",
            "event_day = TIMESTAMPTZ '2011-12-30 10:00+00' OR event_day = TIMESTAMPTZ '2020-01-01 00:00+00'",
        ),
    ] {
        let query = |predicate: &str| {
            lower_ok(&zone_schema(zone), &format!("SELECT id FROM events WHERE {predicate}"))
        };
        assert_eq!(query(membership), query(expanded));
    }
}
