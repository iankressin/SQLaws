use super::decode::DecodeError;
use super::numbers::{int_prefix, split_sign};

const MAX_OFFSET_HOURS: i32 = 15;
const SECONDS_PER_MINUTE: i32 = 60;
const MINUTES_PER_HOUR: i32 = 60;

/// An entry of `PostgreSQL`'s `Default` time-zone abbreviation set: a fixed offset east of UTC
/// (flagged when it denotes daylight-saving time) or a zone whose offset depends on the date.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum ZoneAbbreviation {
    Standard(i32),
    Daylight(i32),
    Dynamic(&'static str),
}

const UTC_ZONE_NAMES: &[&str] = &[
    "etc/gmt",
    "etc/gmt+0",
    "etc/gmt-0",
    "etc/gmt0",
    "etc/greenwich",
    "etc/uct",
    "etc/universal",
    "etc/utc",
    "etc/zulu",
    "gmt",
    "gmt+0",
    "gmt-0",
    "gmt0",
    "greenwich",
    "uct",
    "universal",
    "utc",
    "z",
    "zulu",
];

const ABBREVIATIONS: &[(&[&str], ZoneAbbreviation)] = &[
    (&["acdt", "acsst", "cadt", "sadt"], ZoneAbbreviation::Daylight(37_800)),
    (&["acst", "cast"], ZoneAbbreviation::Standard(34_200)),
    (&["act", "cot", "est", "pet"], ZoneAbbreviation::Standard(-18_000)),
    (&["acwst"], ZoneAbbreviation::Standard(31_500)),
    (&["adt", "clst", "pyst"], ZoneAbbreviation::Daylight(-10_800)),
    (&["aedt", "aesst"], ZoneAbbreviation::Daylight(39_600)),
    (
        &["aest", "chut", "ddut", "ligt", "mpt", "pgt", "trut", "yapt"],
        ZoneAbbreviation::Standard(36_000),
    ),
    (&["aft"], ZoneAbbreviation::Standard(16_200)),
    (&["akdt"], ZoneAbbreviation::Daylight(-28_800)),
    (&["akst", "gamt"], ZoneAbbreviation::Standard(-32_400)),
    (&["almst"], ZoneAbbreviation::Daylight(25_200)),
    (&["almt", "bdt", "btt", "xjt"], ZoneAbbreviation::Standard(21_600)),
    (&["amst"], ZoneAbbreviation::Dynamic("Asia/Yerevan")),
    (&["amt", "ast", "bot"], ZoneAbbreviation::Standard(-14_400)),
    (&["anast", "anat"], ZoneAbbreviation::Dynamic("Asia/Anadyr")),
    (&["arst", "art"], ZoneAbbreviation::Dynamic("America/Argentina/Buenos_Aires")),
    (&["awsst", "ulast", "wdt"], ZoneAbbreviation::Daylight(32_400)),
    (&["awst", "bnt", "bort", "cct", "hkt", "myt", "pht"], ZoneAbbreviation::Standard(28_800)),
    (&["azost", "egst"], ZoneAbbreviation::Daylight(0)),
    (&["azot", "egt"], ZoneAbbreviation::Standard(-3600)),
    (&["azst", "azt"], ZoneAbbreviation::Dynamic("Asia/Baku")),
    (&["bdst", "cest", "cetdst", "mest", "mesz", "metdst"], ZoneAbbreviation::Daylight(7200)),
    (&["bra", "brt", "gft", "pmst", "uyt", "wgt"], ZoneAbbreviation::Standard(-10_800)),
    (&["brst", "pmdt", "uyst", "wgst"], ZoneAbbreviation::Daylight(-7200)),
    (&["bst", "wetdst"], ZoneAbbreviation::Daylight(3600)),
    (&["cdt"], ZoneAbbreviation::Daylight(-18_000)),
    (&["cet", "met", "mez", "wat"], ZoneAbbreviation::Standard(3600)),
    (&["chadt"], ZoneAbbreviation::Daylight(49_500)),
    (&["chast"], ZoneAbbreviation::Standard(45_900)),
    (&["ckt"], ZoneAbbreviation::Dynamic("Pacific/Rarotonga")),
    (&["clt"], ZoneAbbreviation::Dynamic("America/Santiago")),
    (&["cst", "galt"], ZoneAbbreviation::Standard(-21_600)),
    (&["cxt", "ict", "wast"], ZoneAbbreviation::Standard(25_200)),
    (&["davt"], ZoneAbbreviation::Dynamic("Antarctica/Davis")),
    (&["easst", "east"], ZoneAbbreviation::Dynamic("Pacific/Easter")),
    (&["eat", "fet"], ZoneAbbreviation::Standard(10_800)),
    (&["edt"], ZoneAbbreviation::Daylight(-14_400)),
    (&["eest", "eetdst", "idt"], ZoneAbbreviation::Daylight(10_800)),
    (&["eet", "ist", "sast"], ZoneAbbreviation::Standard(7200)),
    (&["fjst", "nzdt"], ZoneAbbreviation::Daylight(46_800)),
    (
        &["fjt", "gilt", "mht", "nzst", "nzt", "tvt", "wakt", "wft"],
        ZoneAbbreviation::Standard(43_200),
    ),
    (&["fkst", "fkt"], ZoneAbbreviation::Dynamic("Atlantic/Stanley")),
    (&["fnst"], ZoneAbbreviation::Daylight(-3600)),
    (&["fnt"], ZoneAbbreviation::Standard(-7200)),
    (&["gest", "get"], ZoneAbbreviation::Dynamic("Asia/Tbilisi")),
    (&["gmt", "uct", "ut", "utc", "wet", "z", "zulu"], ZoneAbbreviation::Standard(0)),
    (&["gyt"], ZoneAbbreviation::Dynamic("America/Guyana")),
    (&["hst", "taht"], ZoneAbbreviation::Standard(-36_000)),
    (&["iot"], ZoneAbbreviation::Dynamic("Indian/Chagos")),
    (&["irkst", "irkt"], ZoneAbbreviation::Dynamic("Asia/Irkutsk")),
    (&["irt"], ZoneAbbreviation::Standard(12_600)),
    (&["jayt", "jst", "kst", "pwt"], ZoneAbbreviation::Standard(32_400)),
    (&["kdt"], ZoneAbbreviation::Daylight(36_000)),
    (&["kgst", "pkst", "uzst", "yekst"], ZoneAbbreviation::Daylight(21_600)),
    (&["kgt"], ZoneAbbreviation::Dynamic("Asia/Bishkek")),
    (&["kost"], ZoneAbbreviation::Dynamic("Pacific/Kosrae")),
    (&["krast", "krat"], ZoneAbbreviation::Dynamic("Asia/Krasnoyarsk")),
    (&["lhdt"], ZoneAbbreviation::Dynamic("Australia/Lord_Howe")),
    (&["lhst"], ZoneAbbreviation::Standard(37_800)),
    (&["lint"], ZoneAbbreviation::Dynamic("Pacific/Kiritimati")),
    (&["lkt"], ZoneAbbreviation::Dynamic("Asia/Colombo")),
    (&["magst", "magt"], ZoneAbbreviation::Dynamic("Asia/Magadan")),
    (&["mart"], ZoneAbbreviation::Standard(-34_200)),
    (&["mawt"], ZoneAbbreviation::Dynamic("Antarctica/Mawson")),
    (&["mdt"], ZoneAbbreviation::Daylight(-21_600)),
    (&["mmt"], ZoneAbbreviation::Standard(23_400)),
    (&["msd"], ZoneAbbreviation::Daylight(14_400)),
    (&["msk"], ZoneAbbreviation::Dynamic("Europe/Moscow")),
    (&["mst"], ZoneAbbreviation::Standard(-25_200)),
    (&["must"], ZoneAbbreviation::Daylight(18_000)),
    (&["mut", "ret", "sct"], ZoneAbbreviation::Standard(14_400)),
    (&["mvt", "pkt", "tft", "tjt", "uzt"], ZoneAbbreviation::Standard(18_000)),
    (&["ndt"], ZoneAbbreviation::Daylight(-9000)),
    (&["nft", "nst"], ZoneAbbreviation::Standard(-12_600)),
    (&["novst", "novt"], ZoneAbbreviation::Dynamic("Asia/Novosibirsk")),
    (&["npt"], ZoneAbbreviation::Standard(20_700)),
    (&["nut"], ZoneAbbreviation::Dynamic("Pacific/Niue")),
    (&["omsst", "omst"], ZoneAbbreviation::Dynamic("Asia/Omsk")),
    (&["pdt"], ZoneAbbreviation::Daylight(-25_200)),
    (&["petst", "pett"], ZoneAbbreviation::Dynamic("Asia/Kamchatka")),
    (&["pont", "vut"], ZoneAbbreviation::Standard(39_600)),
    (&["pst"], ZoneAbbreviation::Standard(-28_800)),
    (&["pyt"], ZoneAbbreviation::Dynamic("America/Asuncion")),
    (&["sgt"], ZoneAbbreviation::Dynamic("Asia/Singapore")),
    (&["tkt"], ZoneAbbreviation::Dynamic("Pacific/Fakaofo")),
    (&["tmt"], ZoneAbbreviation::Dynamic("Asia/Ashgabat")),
    (&["tot"], ZoneAbbreviation::Standard(46_800)),
    (&["ulat"], ZoneAbbreviation::Dynamic("Asia/Ulaanbaatar")),
    (&["vet"], ZoneAbbreviation::Dynamic("America/Caracas")),
    (&["vlast", "vlat"], ZoneAbbreviation::Dynamic("Asia/Vladivostok")),
    (&["volt"], ZoneAbbreviation::Dynamic("Europe/Volgograd")),
    (&["wadt"], ZoneAbbreviation::Daylight(28_800)),
    (&["yakst", "yakt"], ZoneAbbreviation::Dynamic("Asia/Yakutsk")),
    (&["yekt"], ZoneAbbreviation::Dynamic("Asia/Yekaterinburg")),
];

pub(super) fn abbreviation(word: &str) -> Option<ZoneAbbreviation> {
    let (_, abbreviation) = ABBREVIATIONS.iter().find(|(names, _)| names.contains(&word))?;
    Some(*abbreviation)
}

/// Whether a lower-cased zone name always denotes UTC, whatever time-zone database is installed.
pub(super) fn is_utc_zone_name(name: &str) -> bool {
    UTC_ZONE_NAMES.binary_search(&name).is_ok()
}

/// Reads a signed numeric UTC offset (`-8`, `-0800`, `+05:30`, `+05:30:15`) into seconds east of
/// UTC. Hours run to 15, and four or more characters without a colon are `hhmm`.
pub(super) fn parse_numeric_offset(text: &str) -> Result<i32, DecodeError> {
    if !text.starts_with(['-', '+']) {
        return Err(DecodeError::Malformed);
    }
    let (negative, digits) = split_sign(text);
    let ([hours, minutes, seconds], rest) = offset_parts(digits, text.len())?;
    let in_range = (0..=MAX_OFFSET_HOURS).contains(&hours)
        && (0..MINUTES_PER_HOUR).contains(&minutes)
        && (0..SECONDS_PER_MINUTE).contains(&seconds);
    if !in_range {
        return Err(DecodeError::OffsetOutOfRange);
    }
    if !rest.is_empty() {
        return Err(DecodeError::Malformed);
    }
    let magnitude = (hours * MINUTES_PER_HOUR + minutes) * SECONDS_PER_MINUTE + seconds;
    Ok(if negative { -magnitude } else { magnitude })
}

fn offset_parts(digits: &str, signed_length: usize) -> Result<([i32; 3], &str), DecodeError> {
    let (hours, rest) = int_prefix(digits).map_err(|_| DecodeError::OffsetOutOfRange)?;
    if rest.is_empty() && signed_length > 3 {
        return Ok(([hours / 100, hours % 100, 0], rest));
    }
    let (minutes, rest) = colon_part(rest)?;
    let (seconds, rest) = colon_part(rest)?;
    Ok(([hours, minutes, seconds], rest))
}

fn colon_part(text: &str) -> Result<(i32, &str), DecodeError> {
    let Some(digits) = text.strip_prefix(':') else { return Ok((0, text)) };
    int_prefix(digits).map_err(|_| DecodeError::OffsetOutOfRange)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::temporal::rules::ZoneRules;

    #[test]
    fn abbreviations_are_listed_once_and_dynamic_ones_name_bundled_zones() {
        let names: Vec<&str> =
            ABBREVIATIONS.iter().flat_map(|(names, _)| *names).copied().collect();
        assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), names.len());
        assert!(UTC_ZONE_NAMES.windows(2).all(|pair| pair[0] < pair[1]));
        for (names, abbreviation) in ABBREVIATIONS {
            if let ZoneAbbreviation::Dynamic(zone) = abbreviation {
                assert!(ZoneRules::named(zone).is_some(), "{names:?} -> {zone}");
            }
        }
    }

    #[test]
    fn abbreviations_carry_offsets_east_of_utc() {
        assert_eq!(abbreviation("pst"), Some(ZoneAbbreviation::Standard(-28_800)));
        assert_eq!(abbreviation("cest"), Some(ZoneAbbreviation::Daylight(7_200)));
        assert_eq!(abbreviation("msk"), Some(ZoneAbbreviation::Dynamic("Europe/Moscow")));
        assert_eq!(abbreviation("mon"), None);
    }

    #[test]
    fn numeric_offsets_follow_iso_sign_convention() {
        assert_eq!(parse_numeric_offset("-8"), Ok(-28_800));
        assert_eq!(parse_numeric_offset("-800"), Ok(-28_800));
        assert_eq!(parse_numeric_offset("+0530"), Ok(19_800));
        assert_eq!(parse_numeric_offset("+05:30:15"), Ok(19_815));
        assert_eq!(parse_numeric_offset("+05:"), Ok(18_000));
        assert_eq!(parse_numeric_offset("+053015"), Err(DecodeError::OffsetOutOfRange));
        assert_eq!(parse_numeric_offset("+16"), Err(DecodeError::OffsetOutOfRange));
        assert_eq!(parse_numeric_offset("+05.5"), Err(DecodeError::Malformed));
        assert_eq!(parse_numeric_offset("08"), Err(DecodeError::Malformed));
    }
}
