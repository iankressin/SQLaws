use std::collections::BTreeSet;

use sqlws_ir::{Date, SqlType, Timestamp};

use super::{
    DateOrder, Interval, IntervalError, IntervalParts, SessionSettings, SessionTimeZone,
    TemporalError, TimeUnit, UtcOffset, parse_date, parse_timestamp, parse_timestamptz,
};
use crate::tsv;

type Session = (&'static str, SessionSettings);

fn outcome(token: &str) -> String {
    let ungrouped = token.replace('_', "");
    ungrouped.parse::<i64>().map_or_else(|_| token.to_owned(), |value| value.to_string())
}

fn session(time_zone: SessionTimeZone, date_order: DateOrder) -> SessionSettings {
    SessionSettings { time_zone, date_order, ..SessionSettings::default() }
}

fn named_session(zone: &str) -> SessionSettings {
    session(SessionTimeZone::Named(zone.to_owned()), DateOrder::Mdy)
}

fn fixed_sessions() -> Vec<Session> {
    let sessions = [
        ("UtcMdy", 0, DateOrder::Mdy),
        ("KolkataDmy", 19_800, DateOrder::Dmy),
        ("PacificYmd", -28_800, DateOrder::Ymd),
    ];
    let fixed = |seconds_east| SessionTimeZone::Fixed(UtcOffset::from_seconds_east(seconds_east));
    sessions.map(|(name, seconds_east, order)| (name, session(fixed(seconds_east), order))).into()
}

fn zone_sessions() -> Vec<Session> {
    let zones = [
        ("Utc", "UTC"),
        ("NewYork", "America/New_York"),
        ("SaoPaulo", "America/Sao_Paulo"),
        ("Moscow", "Europe/Moscow"),
        ("Apia", "Pacific/Apia"),
        ("LordHowe", "Australia/Lord_Howe"),
        ("Kathmandu", "Asia/Kathmandu"),
        ("Casablanca", "Africa/Casablanca"),
        ("Dublin", "Europe/Dublin"),
    ];
    let zone = |setting| SessionTimeZone::from_setting(setting).expect("a known zone");
    zones.map(|(name, setting)| (name, session(zone(setting), DateOrder::Mdy))).into()
}

fn parse_sessions<'s>(field: &str, sessions: &'s [Session]) -> Vec<&'s Session> {
    if field == "ALL" {
        return sessions.iter().collect();
    }
    let find = |name| sessions.iter().find(|(known, _)| *known == name);
    field
        .split(',')
        .map(|name| find(name).unwrap_or_else(|| panic!("unknown session {name:?}")))
        .collect()
}

fn assert_matches_postgres(table: &str, sessions: &[Session], min_checks: usize) {
    let mut cases = Vec::new();
    for [input, names, date, timestamp, timestamptz] in
        tsv::rows(table, ["input", "sessions", "date", "timestamp", "timestamptz"])
    {
        let input = tsv::unescape(input);
        let expected = [date, timestamp, timestamptz].map(outcome);
        for session in parse_sessions(names, sessions) {
            cases.push((input.clone(), session, expected.clone()));
        }
    }
    let checks = cases.iter().map(|(_, _, expected)| expected.len()).sum::<usize>();
    assert!(checks > min_checks, "only {checks} checks");
    let covered: BTreeSet<&str> = cases.iter().map(|(_, (name, _), _)| *name).collect();
    assert_eq!(covered.len(), sessions.len(), "sessions with cases: {covered:?}");
    tsv::assert_no_mismatches(&cases, |(input, (name, settings), expected)| {
        let observed = observe(input, settings);
        (observed != *expected)
            .then(|| format!("{input:?} {name}: expected {expected:?}, got {observed:?}"))
    });
}

fn error_kind(error: &TemporalError, ty: SqlType, input: &str) -> &'static str {
    let type_name = match ty {
        SqlType::Date => "date",
        SqlType::Timestamp => "timestamp",
        SqlType::TimestampTz => "timestamp with time zone",
        SqlType::Int | SqlType::Bool | SqlType::Text | SqlType::Numeric | SqlType::Opaque => {
            panic!("not a temporal type: {ty}")
        }
    };
    let range_subject = if ty == SqlType::Date { "date" } else { "timestamp" };
    let (kind, reported, message) = match error {
        TemporalError::InvalidSyntax { ty: reported, .. } => {
            let message = format!("invalid input syntax for type {type_name}: \"{input}\"");
            ("syntax", Some(reported), message)
        }
        TemporalError::FieldOutOfRange { ty: reported, .. } => {
            let message = format!("date/time field value out of range: \"{input}\"");
            ("field_range", Some(reported), message)
        }
        TemporalError::TimeZoneDisplacementOutOfRange { ty: reported, .. } => {
            let message = format!("time zone displacement out of range: \"{input}\"");
            ("zone_range", Some(reported), message)
        }
        TemporalError::OutOfRange { ty: reported, .. } => {
            let message = format!("{range_subject} out of range: \"{input}\"");
            ("range", Some(reported), message)
        }
        TemporalError::NamedTimeZone { zone } => {
            ("named", None, format!("time zone \"{zone}\" not recognized"))
        }
        TemporalError::ClockDependent { ty: reported, .. } => {
            let message = format!(
                "{type_name} input \"{input}\" depends on the current time, which sqlws does not model"
            );
            ("clock", Some(reported), message)
        }
        TemporalError::Interval(_) => panic!("{ty} input reported as an interval"),
    };
    assert_eq!(error.to_string(), message, "message for {input:?} as {ty}");
    if let Some(reported) = reported {
        assert_eq!(*reported, ty, "reported type for {input:?}");
    }
    kind
}

fn observe_date(input: &str, session: &SessionSettings) -> String {
    match parse_date(input, session) {
        Ok(Date::INFINITY) => "+inf".to_owned(),
        Ok(Date::NEG_INFINITY) => "-inf".to_owned(),
        Ok(date) => date.days().to_string(),
        Err(error) => error_kind(&error, SqlType::Date, input).to_owned(),
    }
}

fn observe_timestamp(result: Result<Timestamp, TemporalError>, ty: SqlType, input: &str) -> String {
    match result {
        Ok(Timestamp::INFINITY) => "+inf".to_owned(),
        Ok(Timestamp::NEG_INFINITY) => "-inf".to_owned(),
        Ok(timestamp) => timestamp.micros().to_string(),
        Err(error) => error_kind(&error, ty, input).to_owned(),
    }
}

fn observe(input: &str, settings: &SessionSettings) -> [String; 3] {
    [
        observe_date(input, settings),
        observe_timestamp(parse_timestamp(input, settings), SqlType::Timestamp, input),
        observe_timestamp(parse_timestamptz(input, settings), SqlType::TimestampTz, input),
    ]
}

#[test]
fn matches_postgres_16_for_every_recorded_input() {
    assert_matches_postgres(include_str!("pg16_cases.tsv"), &fixed_sessions(), 3_000);
}

#[test]
fn matches_postgres_16_under_named_time_zones() {
    assert_matches_postgres(include_str!("pg16_zone_cases.tsv"), &zone_sessions(), 20_000);
}

#[test]
fn named_session_zone_reads_zoneless_timestamptz() {
    let session = named_session("America/Sao_Paulo");
    let cases = [
        ("2026-11-01", ["9_801", "846_806_400_000_000", "846_817_200_000_000"]),
        ("2026-11-01 10:00", ["9_801", "846_842_400_000_000", "846_853_200_000_000"]),
        ("2026-11-01 10:00-03", ["9_801", "846_842_400_000_000", "846_853_200_000_000"]),
    ];
    for (input, expected) in cases {
        assert_eq!(observe(input, &session), expected.map(outcome), "{input}");
    }
}

#[test]
fn named_session_zones_resolve_gaps_and_overlaps_like_postgres() {
    let cases = [
        ("America/New_York", "2026-03-08 02:30", "2026-03-08 07:30+00"),
        ("America/New_York", "2026-11-01 01:30", "2026-11-01 06:30+00"),
        ("America/Sao_Paulo", "2018-11-04 00:30", "2018-11-04 03:30+00"),
        ("America/New_York", "2200-07-01 12:00", "2200-07-01 16:00+00"),
        ("America/New_York", "10000-07-01 12:00", "10000-07-01 16:00+00"),
        ("America/New_York", "100000-07-01 12:00", "100000-07-01 16:00+00"),
        ("America/New_York", "294276-07-01 12:00", "294276-07-01 16:00+00"),
        ("America/New_York", "294276-12-31 18:00", "294276-12-31 23:00+00"),
        ("America/New_York", "1800-07-01 12:00", "1800-07-01 16:56:02+00"),
        ("america/new_york", "4714-11-23 23:00 BC", "4714-11-24 03:56:02+00 BC"),
        ("UTC+05", "2026-01-01 00:00", "2026-01-01 05:00+00"),
    ];
    for (zone, local, utc) in cases {
        let expected = parse_timestamptz(utc, &SessionSettings::default());
        assert_eq!(parse_timestamptz(local, &named_session(zone)), expected, "{local} in {zone}");
    }
    let overflow = parse_timestamptz("294276-12-31 19:30", &named_session("America/New_York"));
    assert!(matches!(overflow, Err(TemporalError::OutOfRange { .. })), "{overflow:?}");
}

#[test]
fn zone_errors_name_the_zone() {
    for input in ["2026-11-01 10:00 Mars/Olympus", "2026-11-01 10:00 UTC+168"] {
        assert_eq!(observe(input, &SessionSettings::default()), ["named"; 3], "{input}");
    }
}

fn observe_interval(input: &str, field: Option<TimeUnit>) -> String {
    match Interval::parse(input, field) {
        Ok(Interval { months, days, micros }) => format!("{months} {days} {micros}"),
        Err(IntervalError::InvalidSyntax { .. }) => "syntax".to_owned(),
        Err(IntervalError::OutOfRange { .. }) => "range".to_owned(),
        Err(error) => error.to_string(),
    }
}

#[test]
fn matches_postgres_16_for_every_recorded_interval() {
    let table = include_str!("pg16_interval_cases.tsv");
    tsv::assert_no_mismatches(&tsv::rows(table, ["input", "interval"]), |[input, expected]| {
        let observed = observe_interval(&tsv::unescape(input), None);
        (observed != *expected)
            .then(|| format!("{input:?}: expected {expected:?}, got {observed:?}"))
    });
}

#[test]
fn a_named_interval_field_counts_bare_numbers_and_drops_smaller_parts() {
    let cases = [
        (TimeUnit::Year, "1", "12 0 0"),
        (TimeUnit::Year, "-14 months", "-12 0 0"),
        (TimeUnit::Month, "1-2 3 4:05", "14 0 0"),
        (TimeUnit::Day, "1 2:03", "0 1 0"),
        (TimeUnit::Hour, "1 day 90 minutes", "0 1 3600000000"),
        (TimeUnit::Minute, "-90.5", "0 0 -5400000000"),
        (TimeUnit::Second, "1.5", "0 0 1500000"),
    ];
    for (field, input, expected) in cases {
        assert_eq!(observe_interval(input, Some(field)), expected, "{input:?} {field:?}");
    }
    let iso = "ISO 8601 interval input \"P1DT2H\" is not supported";
    assert_eq!(observe_interval("P1DT2H", None), iso);
}

#[test]
fn interval_parts_add_up_unless_they_overflow() {
    let interval = |months, days, micros| Some(Interval { months, days, micros });
    let cases = [
        ([1, 2, 3, 4, 5, 6], 7.5, interval(14, 25, 18_367_500_000)),
        ([0, 0, 0, 0, -1, 30], -0.000_001_5, interval(0, 0, -1_800_000_002)),
        ([i32::MAX, 0, 0, 0, 0, 0], 0.0, None),
        ([0, 0, i32::MAX, 0, 0, 0], 0.0, None),
        ([0; 6], 1e13, None),
        ([0; 6], f64::NAN, None),
    ];
    for (whole, seconds, expected) in cases {
        let parts = IntervalParts { whole, seconds };
        assert_eq!(Interval::from_parts(parts), expected, "{parts:?}");
    }
}

fn assert_fixed(settings: &[(&str, i32)]) {
    for (setting, seconds_east) in settings {
        let fixed = SessionTimeZone::Fixed(UtcOffset::from_seconds_east(*seconds_east));
        assert_eq!(SessionTimeZone::from_setting(setting), Some(fixed), "{setting:?}");
    }
}

fn assert_named(settings: &[&str]) {
    for setting in settings {
        let named = SessionTimeZone::Named((*setting).to_owned());
        assert_eq!(SessionTimeZone::from_setting(setting), Some(named), "{setting:?}");
    }
}

fn assert_rejected(settings: &[&str]) {
    for setting in settings {
        assert_eq!(SessionTimeZone::from_setting(setting), None, "{setting:?}");
    }
}

#[test]
fn session_settings_read_time_zones_numbers_posix_specs_and_date_orders() {
    let utc =
        ["UTC", "utc", " GMT ", "Z", "Zulu", "Etc/UTC", "Etc/GMT", "Universal", "UCT", "Greenwich"];
    assert_fixed(&utc.map(|setting| (setting, 0)));
    assert_fixed(&[("+05:30", 19_800), ("-08:00", -28_800), ("-0330", -12_600)]);
    assert_fixed(&[("+05:30:15", 19_815)]);
    assert_named(&["America/Sao_Paulo", "america/new_york", ":Europe/Moscow"]);
    assert_rejected(&["::Europe/Moscow", ":UTC+05", ":", "+25:00", "-5:3x", "+", "", "   "]);
    assert_rejected(&["Mars/Olympus", "Etc/Unknown", "America/"]);
    assert_fixed(&[("5", 18_000), ("5.5", 19_800), ("0.1", 360), ("5.123", 18_442)]);
    assert_fixed(&[("167.9", 604_440), (".5", 1_800), ("00005.5000", 19_800)]);
    assert_fixed(&[("0.0002777778", 1), ("0.000277777", 0), ("0.0005555556", 2)]);
    assert_fixed(&[("0.00027777777777777777", 1), ("0.000277777777777777", 0)]);
    assert_fixed(&[("0.99999999999999999999", 3_600), ("1.0000000000000000000000001", 3_600)]);
    assert_fixed(&[("167.9999999999999", 604_799)]);
    assert_named(&["UTC+05", "UTC+167:59:60", "EST5EDT4:30:30", "<+05>-5:00:00"]);
    assert_rejected(&["UTC+05:30:30", "UTC+167:59:59", "<+05>-0:00:30", "EST5:00:01EDT"]);
    assert_rejected(&["168", "167.99999999999999", "0530", "5:30", "1e1", "UTC+168", "abc25def"]);
    assert_eq!(DateOrder::from_setting(" dmy "), Some(DateOrder::Dmy));
    assert_eq!(DateOrder::from_setting("YMD"), Some(DateOrder::Ymd));
    assert_eq!(DateOrder::from_setting("MDY"), Some(DateOrder::Mdy));
    assert_eq!(DateOrder::from_setting("ISO"), None);
}
