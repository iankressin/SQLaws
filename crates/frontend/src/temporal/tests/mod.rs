use std::fmt::Debug;

use sqlws_ir::{Date, SqlType, Timestamp};

use super::{
    DateOrder, SessionSettings, SessionTimeZone, TemporalError, UtcOffset, parse_date,
    parse_timestamp, parse_timestamptz,
};
use crate::tsv;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Session {
    UtcMdy,
    KolkataDmy,
    PacificYmd,
}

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

type Case<S> = (String, Vec<S>, [Expect; 3]);

const ALL: &[Session] = &[Session::UtcMdy, Session::KolkataDmy, Session::PacificYmd];

/// Named `TimeZone` sessions (`DateStyle` ISO, MDY) of the zone-aware recorded cases.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum ZoneSession {
    Utc,
    NewYork,
    SaoPaulo,
    Moscow,
    Apia,
    LordHowe,
    Kathmandu,
    Casablanca,
    Dublin,
}

const ALL_ZONES: &[ZoneSession] = &[
    ZoneSession::Utc,
    ZoneSession::NewYork,
    ZoneSession::SaoPaulo,
    ZoneSession::Moscow,
    ZoneSession::Apia,
    ZoneSession::LordHowe,
    ZoneSession::Kathmandu,
    ZoneSession::Casablanca,
    ZoneSession::Dublin,
];

impl ZoneSession {
    const fn setting(self) -> &'static str {
        match self {
            Self::Utc => "UTC",
            Self::NewYork => "America/New_York",
            Self::SaoPaulo => "America/Sao_Paulo",
            Self::Moscow => "Europe/Moscow",
            Self::Apia => "Pacific/Apia",
            Self::LordHowe => "Australia/Lord_Howe",
            Self::Kathmandu => "Asia/Kathmandu",
            Self::Casablanca => "Africa/Casablanca",
            Self::Dublin => "Europe/Dublin",
        }
    }

    fn settings(self) -> SessionSettings {
        let time_zone = SessionTimeZone::from_setting(self.setting()).expect("a known zone");
        SessionSettings { time_zone, date_order: DateOrder::Mdy, ..SessionSettings::default() }
    }
}

impl Session {
    fn settings(self) -> SessionSettings {
        let (seconds_east, date_order) = match self {
            Self::UtcMdy => (0, DateOrder::Mdy),
            Self::KolkataDmy => (19_800, DateOrder::Dmy),
            Self::PacificYmd => (-28_800, DateOrder::Ymd),
        };
        let time_zone = SessionTimeZone::Fixed(UtcOffset::from_seconds_east(seconds_east));
        SessionSettings { time_zone, date_order, ..SessionSettings::default() }
    }
}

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

fn cases<S: Copy + Debug>(table: &str, all: &[S]) -> Vec<Case<S>> {
    tsv::rows(table, ["input", "sessions", "date", "timestamp", "timestamptz"])
        .into_iter()
        .map(|[input, sessions, date, timestamp, timestamptz]| {
            let expected = [date, timestamp, timestamptz].map(Expect::parse);
            (tsv::unescape(input), parse_sessions(sessions, all), expected)
        })
        .collect()
}

fn parse_sessions<S: Copy + Debug>(field: &str, all: &[S]) -> Vec<S> {
    if field == "ALL" {
        return all.to_vec();
    }
    field
        .split(',')
        .map(|name| {
            let session = all.iter().find(|session| format!("{session:?}") == name);
            *session.unwrap_or_else(|| panic!("unknown session {name:?}"))
        })
        .collect()
}

fn recorded_cases() -> Vec<Case<Session>> {
    cases(include_str!("pg16_cases.tsv"), ALL)
}

fn zone_cases() -> Vec<Case<ZoneSession>> {
    cases(include_str!("pg16_zone_cases.tsv"), ALL_ZONES)
}

fn postgres_message(error: &TemporalError, ty: SqlType, input: &str) -> Option<String> {
    let type_name = match ty {
        SqlType::Date => "date",
        SqlType::Timestamp => "timestamp",
        SqlType::TimestampTz => "timestamp with time zone",
        SqlType::Int | SqlType::Bool | SqlType::Text | SqlType::Numeric | SqlType::Opaque => {
            unreachable!("not a temporal type")
        }
    };
    let range_subject = if ty == SqlType::Date { "date" } else { "timestamp" };
    match error {
        TemporalError::InvalidSyntax { .. } => {
            Some(format!("invalid input syntax for type {type_name}: \"{input}\""))
        }
        TemporalError::FieldOutOfRange { .. } => {
            Some(format!("date/time field value out of range: \"{input}\""))
        }
        TemporalError::TimeZoneDisplacementOutOfRange { .. } => {
            Some(format!("time zone displacement out of range: \"{input}\""))
        }
        TemporalError::OutOfRange { .. } => {
            Some(format!("{range_subject} out of range: \"{input}\""))
        }
        TemporalError::NamedTimeZone { zone } => {
            Some(format!("time zone \"{zone}\" not recognized"))
        }
        TemporalError::ClockDependent { .. } => None,
    }
}

fn error_kind(error: &TemporalError, ty: SqlType, input: &str) -> Expect {
    if let Some(message) = postgres_message(error, ty, input) {
        assert_eq!(error.to_string(), message, "message for {input:?} as {ty}");
    }
    match error {
        TemporalError::InvalidSyntax { ty: reported, .. }
        | TemporalError::FieldOutOfRange { ty: reported, .. }
        | TemporalError::TimeZoneDisplacementOutOfRange { ty: reported, .. }
        | TemporalError::OutOfRange { ty: reported, .. }
        | TemporalError::ClockDependent { ty: reported, .. } => assert_eq!(*reported, ty),
        TemporalError::NamedTimeZone { .. } => {}
    }
    match error {
        TemporalError::InvalidSyntax { .. } => Expect::Syntax,
        TemporalError::FieldOutOfRange { .. } => Expect::FieldRange,
        TemporalError::TimeZoneDisplacementOutOfRange { .. } => Expect::ZoneRange,
        TemporalError::OutOfRange { .. } => Expect::Range,
        TemporalError::ClockDependent { .. } => Expect::Clock,
        TemporalError::NamedTimeZone { .. } => Expect::Named,
    }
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
    let cases = recorded_cases();
    let mismatches: Vec<String> = cases
        .iter()
        .flat_map(|(input, sessions, expected)| {
            sessions.iter().filter_map(move |session| {
                let observed = observe(input, &session.settings());
                (observed != *expected).then(|| {
                    format!("{input:?} {session:?}: expected {expected:?}, got {observed:?}")
                })
            })
        })
        .collect();
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

#[test]
fn matches_postgres_16_under_named_time_zones() {
    let settings: Vec<(ZoneSession, SessionSettings)> =
        ALL_ZONES.iter().map(|session| (*session, session.settings())).collect();
    let cases = zone_cases();
    let mismatches: Vec<String> = cases
        .iter()
        .flat_map(|(input, sessions, expected)| {
            let settings = &settings;
            sessions.iter().filter_map(move |session| {
                let (_, session_settings) = settings.iter().find(|(known, _)| known == session)?;
                let observed = observe(input, session_settings);
                (observed != *expected).then(|| {
                    format!("{input:?} {session:?}: expected {expected:?}, got {observed:?}")
                })
            })
        })
        .collect();
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

#[test]
fn zone_cases_cover_every_named_session() {
    let cases = zone_cases();
    let checks: usize = cases.iter().map(|(_, sessions, _)| sessions.len() * 3).sum();
    assert!(checks > 20_000);
    for session in ALL_ZONES {
        assert!(cases.iter().any(|(_, sessions, _)| sessions.contains(session)));
    }
}

#[test]
fn recorded_inputs_cover_every_session_and_outcome() {
    let cases = recorded_cases();
    let checks: usize = cases.iter().map(|(_, sessions, _)| sessions.len() * 3).sum();
    assert!(checks > 3_000);
    for session in ALL {
        assert!(cases.iter().any(|(_, sessions, _)| sessions.contains(session)));
    }
}

fn named_session(zone: &str) -> SessionSettings {
    SessionSettings {
        time_zone: SessionTimeZone::Named(zone.to_owned()),
        date_order: DateOrder::Mdy,
        ..SessionSettings::default()
    }
}

#[test]
fn named_session_zone_reads_zoneless_timestamptz() {
    let session = named_session("America/Sao_Paulo");
    assert_eq!(
        parse_timestamptz("2026-11-01 10:00", &session).map(Timestamp::micros),
        Ok(846_853_200_000_000)
    );
    assert_eq!(
        parse_timestamptz("2026-11-01 10:00-03", &session).map(Timestamp::micros),
        Ok(846_853_200_000_000)
    );
    assert_eq!(
        parse_timestamp("2026-11-01 10:00", &session).map(Timestamp::micros),
        Ok(846_842_400_000_000)
    );
    assert_eq!(parse_date("2026-11-01", &session).map(Date::days), Ok(9_801));
    assert_eq!(parse_timestamptz("infinity", &session), Ok(Timestamp::INFINITY));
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
        let session = named_session(zone);
        let expected = parse_timestamptz(utc, &SessionSettings::default());
        assert_eq!(parse_timestamptz(local, &session), expected, "{local} in {zone}");
    }
    let session = named_session("America/New_York");
    let overflow = parse_timestamptz("294276-12-31 19:30", &session);
    assert!(matches!(overflow, Err(TemporalError::OutOfRange { .. })), "{overflow:?}");
}

#[test]
fn zone_errors_name_the_zone() {
    let session = SessionSettings::default();
    assert_eq!(
        parse_timestamp("2026-11-01 10:00 Mars/Olympus", &session),
        Err(TemporalError::NamedTimeZone { zone: "mars/olympus".to_owned() })
    );
    assert_eq!(
        parse_timestamptz("2026-11-01 10:00 UTC+168", &session).map_err(|error| error.to_string()),
        Err("time zone \"utc+168\" not recognized".to_owned())
    );
    assert_eq!(
        parse_timestamptz("now", &session).map_err(|error| error.to_string()),
        Err("timestamp with time zone input \"now\" depends on the current time, which sqlws \
             does not model"
            .to_owned())
    );
}

#[test]
fn session_time_zone_settings() {
    let fixed = |seconds_east| SessionTimeZone::Fixed(UtcOffset::from_seconds_east(seconds_east));
    for utc in
        ["UTC", "utc", " GMT ", "Z", "Zulu", "Etc/UTC", "Etc/GMT", "Universal", "UCT", "Greenwich"]
    {
        assert_eq!(SessionTimeZone::from_setting(utc), Some(fixed(0)), "{utc}");
    }
    assert_eq!(SessionTimeZone::from_setting("+05:30"), Some(fixed(19_800)));
    assert_eq!(SessionTimeZone::from_setting("-08:00"), Some(fixed(-28_800)));
    assert_eq!(SessionTimeZone::from_setting("-0330"), Some(fixed(-12_600)));
    assert_eq!(SessionTimeZone::from_setting("+05:30:15"), Some(fixed(19_815)));
    assert_eq!(
        SessionTimeZone::from_setting("America/Sao_Paulo"),
        Some(SessionTimeZone::Named("America/Sao_Paulo".to_owned()))
    );
    assert_eq!(
        SessionTimeZone::from_setting("america/new_york"),
        Some(SessionTimeZone::Named("america/new_york".to_owned()))
    );
    assert_eq!(
        SessionTimeZone::from_setting(":Europe/Moscow"),
        Some(SessionTimeZone::Named(":Europe/Moscow".to_owned()))
    );
    for invalid in ["::Europe/Moscow", ":UTC+05", ":"] {
        assert_eq!(SessionTimeZone::from_setting(invalid), None, "{invalid:?}");
    }
    for invalid in ["+25:00", "-5:3x", "+", "", "   ", "Mars/Olympus", "Etc/Unknown", "America/"] {
        assert_eq!(SessionTimeZone::from_setting(invalid), None, "{invalid:?}");
    }
}

#[test]
fn session_time_zone_numbers_and_posix_specs() {
    let fixed = |seconds_east| SessionTimeZone::Fixed(UtcOffset::from_seconds_east(seconds_east));
    for (hours, seconds_east) in
        [("5", 18_000), ("5.5", 19_800), ("0.1", 360), ("5.123", 18_442), ("167.9", 604_440)]
    {
        assert_eq!(SessionTimeZone::from_setting(hours), Some(fixed(seconds_east)), "{hours}");
    }
    assert_eq!(SessionTimeZone::from_setting(".5"), Some(fixed(1_800)));
    for (hours, seconds_east) in [
        ("0.0002777778", 1),
        ("0.000277777", 0),
        ("0.0005555556", 2),
        ("0.00027777777777777777", 1),
        ("0.000277777777777777", 0),
        ("0.99999999999999999999", 3_600),
        ("1.0000000000000000000000001", 3_600),
        ("00005.5000", 19_800),
        ("167.9999999999999", 604_799),
    ] {
        assert_eq!(SessionTimeZone::from_setting(hours), Some(fixed(seconds_east)), "{hours}");
    }
    assert_eq!(
        SessionTimeZone::from_setting("UTC+05"),
        Some(SessionTimeZone::Named("UTC+05".to_owned()))
    );
    let posix = named_session("UTC+05");
    assert_eq!(
        parse_timestamptz("2026-01-01 00:00", &posix),
        parse_timestamptz("2026-01-01 05:00+00", &SessionSettings::default())
    );
    for spec in ["UTC+167:59:60", "EST5EDT4:30:30", "<+05>-5:00:00"] {
        assert_eq!(SessionTimeZone::from_setting(spec), Some(SessionTimeZone::Named(spec.into())));
    }
    for leap_seconds in ["UTC+05:30:30", "UTC+167:59:59", "<+05>-0:00:30", "EST5:00:01EDT"] {
        assert_eq!(SessionTimeZone::from_setting(leap_seconds), None, "{leap_seconds:?}");
    }
    for invalid in ["168", "167.99999999999999", "0530", "5:30", "1e1", "UTC+168", "abc25def"] {
        assert_eq!(SessionTimeZone::from_setting(invalid), None, "{invalid:?}");
    }
}

#[test]
fn date_order_settings() {
    assert_eq!(DateOrder::from_setting(" dmy "), Some(DateOrder::Dmy));
    assert_eq!(DateOrder::from_setting("YMD"), Some(DateOrder::Ymd));
    assert_eq!(DateOrder::from_setting("MDY"), Some(DateOrder::Mdy));
    assert_eq!(DateOrder::from_setting("ISO"), None);
}
