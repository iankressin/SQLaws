use std::collections::BTreeSet;

use sqlws_ir::{Date, SqlType, Timestamp};

use super::{
    DateOrder, SessionSettings, SessionTimeZone, TemporalError, UtcOffset, parse_date,
    parse_timestamp, parse_timestamptz,
};
use crate::tsv;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Expect {
    V(i64),
    PosInf,
    NegInf,
    Syntax,
    FieldRange,
    ZoneRange,
    Range,
    Clock,
    Named,
}

/// A session of the recorded cases: its name in the `sessions` column and its settings.
type Session = (&'static str, SessionSettings);

impl Expect {
    fn parse(token: &str) -> Self {
        match token {
            "+inf" => Self::PosInf,
            "-inf" => Self::NegInf,
            "syntax" => Self::Syntax,
            "field_range" => Self::FieldRange,
            "zone_range" => Self::ZoneRange,
            "range" => Self::Range,
            "clock" => Self::Clock,
            "named" => Self::Named,
            value => Self::V(tsv::number(value)),
        }
    }
}

fn session(time_zone: SessionTimeZone, date_order: DateOrder) -> SessionSettings {
    SessionSettings { time_zone, date_order, ..SessionSettings::default() }
}

fn named_session(zone: &str) -> SessionSettings {
    session(SessionTimeZone::Named(zone.to_owned()), DateOrder::Mdy)
}

/// Fixed-offset sessions of `pg16_cases.tsv`.
fn fixed_sessions() -> Vec<Session> {
    let sessions = [
        ("UtcMdy", 0, DateOrder::Mdy),
        ("KolkataDmy", 19_800, DateOrder::Dmy),
        ("PacificYmd", -28_800, DateOrder::Ymd),
    ];
    let fixed = |seconds_east| SessionTimeZone::Fixed(UtcOffset::from_seconds_east(seconds_east));
    sessions.map(|(name, seconds_east, order)| (name, session(fixed(seconds_east), order))).into()
}

/// Named `TimeZone` sessions (`DateStyle` ISO, MDY) of `pg16_zone_cases.tsv`.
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

/// Checks every row of a recorded table, that the table makes more than `min_checks`
/// comparisons, and that every session has at least one row.
fn assert_matches_postgres(table: &str, sessions: &[Session], min_checks: usize) {
    let mut checks = 0;
    let mut covered = BTreeSet::new();
    let mut mismatches = Vec::new();
    for [input, names, date, timestamp, timestamptz] in
        tsv::rows(table, ["input", "sessions", "date", "timestamp", "timestamptz"])
    {
        let input = tsv::unescape(input);
        let expected = [date, timestamp, timestamptz].map(Expect::parse);
        for (name, settings) in parse_sessions(names, sessions) {
            checks += expected.len();
            covered.insert(*name);
            let observed = observe(&input, settings);
            if observed != expected {
                mismatches
                    .push(format!("{input:?} {name}: expected {expected:?}, got {observed:?}"));
            }
        }
    }
    assert!(checks > min_checks, "only {checks} checks");
    assert_eq!(covered.len(), sessions.len(), "sessions with cases: {covered:?}");
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

/// Classifies an error after checking its message against `PostgreSQL`'s and its reported type.
fn error_kind(error: &TemporalError, ty: SqlType, input: &str) -> Expect {
    let type_name = match ty {
        SqlType::Date => "date",
        SqlType::Timestamp => "timestamp",
        SqlType::TimestampTz => "timestamp with time zone",
        SqlType::Int | SqlType::Bool | SqlType::Text | SqlType::Numeric | SqlType::Opaque => {
            unreachable!("not a temporal type")
        }
    };
    let range_subject = if ty == SqlType::Date { "date" } else { "timestamp" };
    let (kind, reported, message) = match error {
        TemporalError::InvalidSyntax { ty: reported, .. } => {
            let message = format!("invalid input syntax for type {type_name}: \"{input}\"");
            (Expect::Syntax, Some(reported), Some(message))
        }
        TemporalError::FieldOutOfRange { ty: reported, .. } => {
            let message = format!("date/time field value out of range: \"{input}\"");
            (Expect::FieldRange, Some(reported), Some(message))
        }
        TemporalError::TimeZoneDisplacementOutOfRange { ty: reported, .. } => {
            let message = format!("time zone displacement out of range: \"{input}\"");
            (Expect::ZoneRange, Some(reported), Some(message))
        }
        TemporalError::OutOfRange { ty: reported, .. } => {
            let message = format!("{range_subject} out of range: \"{input}\"");
            (Expect::Range, Some(reported), Some(message))
        }
        TemporalError::NamedTimeZone { zone } => {
            (Expect::Named, None, Some(format!("time zone \"{zone}\" not recognized")))
        }
        TemporalError::ClockDependent { ty: reported, .. } => (Expect::Clock, Some(reported), None),
    };
    if let Some(message) = message {
        assert_eq!(error.to_string(), message, "message for {input:?} as {ty}");
    }
    if let Some(reported) = reported {
        assert_eq!(*reported, ty, "reported type for {input:?}");
    }
    kind
}

fn observe_date(input: &str, session: &SessionSettings) -> Expect {
    match parse_date(input, session) {
        Ok(Date::INFINITY) => Expect::PosInf,
        Ok(Date::NEG_INFINITY) => Expect::NegInf,
        Ok(date) => Expect::V(i64::from(date.days())),
        Err(error) => error_kind(&error, SqlType::Date, input),
    }
}

fn observe_timestamp(result: Result<Timestamp, TemporalError>, ty: SqlType, input: &str) -> Expect {
    match result {
        Ok(Timestamp::INFINITY) => Expect::PosInf,
        Ok(Timestamp::NEG_INFINITY) => Expect::NegInf,
        Ok(timestamp) => Expect::V(timestamp.micros()),
        Err(error) => error_kind(&error, ty, input),
    }
}

fn observe(input: &str, settings: &SessionSettings) -> [Expect; 3] {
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
    use Expect::{PosInf, V};
    let session = named_session("America/Sao_Paulo");
    let cases = [
        ("2026-11-01", [V(9_801), V(846_806_400_000_000), V(846_817_200_000_000)]),
        ("2026-11-01 10:00", [V(9_801), V(846_842_400_000_000), V(846_853_200_000_000)]),
        ("2026-11-01 10:00-03", [V(9_801), V(846_842_400_000_000), V(846_853_200_000_000)]),
        ("infinity", [PosInf, PosInf, PosInf]),
    ];
    for (input, expected) in cases {
        assert_eq!(observe(input, &session), expected, "{input}");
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
    let session = SessionSettings::default();
    let message = |input| parse_timestamptz(input, &session).map_err(|error| error.to_string());
    assert_eq!(
        parse_timestamp("2026-11-01 10:00 Mars/Olympus", &session),
        Err(TemporalError::NamedTimeZone { zone: "mars/olympus".to_owned() })
    );
    assert_eq!(
        message("2026-11-01 10:00 UTC+168"),
        Err("time zone \"utc+168\" not recognized".to_owned())
    );
    assert_eq!(
        message("now"),
        Err("timestamp with time zone input \"now\" depends on the current time, which sqlws \
             does not model"
            .to_owned())
    );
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
fn session_time_zone_settings() {
    let utc =
        ["UTC", "utc", " GMT ", "Z", "Zulu", "Etc/UTC", "Etc/GMT", "Universal", "UCT", "Greenwich"];
    assert_fixed(&utc.map(|setting| (setting, 0)));
    assert_fixed(&[("+05:30", 19_800), ("-08:00", -28_800), ("-0330", -12_600)]);
    assert_fixed(&[("+05:30:15", 19_815)]);
    assert_named(&["America/Sao_Paulo", "america/new_york", ":Europe/Moscow"]);
    assert_rejected(&["::Europe/Moscow", ":UTC+05", ":", "+25:00", "-5:3x", "+", "", "   "]);
    assert_rejected(&["Mars/Olympus", "Etc/Unknown", "America/"]);
}

#[test]
fn session_time_zone_numbers_and_posix_specs() {
    assert_fixed(&[("5", 18_000), ("5.5", 19_800), ("0.1", 360), ("5.123", 18_442)]);
    assert_fixed(&[("167.9", 604_440), (".5", 1_800), ("00005.5000", 19_800)]);
    assert_fixed(&[("0.0002777778", 1), ("0.000277777", 0), ("0.0005555556", 2)]);
    assert_fixed(&[("0.00027777777777777777", 1), ("0.000277777777777777", 0)]);
    assert_fixed(&[("0.99999999999999999999", 3_600), ("1.0000000000000000000000001", 3_600)]);
    assert_fixed(&[("167.9999999999999", 604_799)]);
    assert_named(&["UTC+05", "UTC+167:59:60", "EST5EDT4:30:30", "<+05>-5:00:00"]);
    assert_eq!(
        parse_timestamptz("2026-01-01 00:00", &named_session("UTC+05")),
        parse_timestamptz("2026-01-01 05:00+00", &SessionSettings::default())
    );
    assert_rejected(&["UTC+05:30:30", "UTC+167:59:59", "<+05>-0:00:30", "EST5:00:01EDT"]);
    assert_rejected(&["168", "167.99999999999999", "0530", "5:30", "1e1", "UTC+168", "abc25def"]);
}

#[test]
fn date_order_settings() {
    assert_eq!(DateOrder::from_setting(" dmy "), Some(DateOrder::Dmy));
    assert_eq!(DateOrder::from_setting("YMD"), Some(DateOrder::Ymd));
    assert_eq!(DateOrder::from_setting("MDY"), Some(DateOrder::Mdy));
    assert_eq!(DateOrder::from_setting("ISO"), None);
}
