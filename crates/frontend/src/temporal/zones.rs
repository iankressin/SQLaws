use super::decode::DecodeError;
use super::numbers::{int_prefix, split_sign};
use ZoneAbbreviation::{Daylight, Dynamic, Standard};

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

const UTC_ZONE_NAMES: &str = "etc/gmt etc/gmt+0 etc/gmt-0 etc/gmt0 etc/greenwich etc/uct \
    etc/universal etc/utc etc/zulu gmt gmt+0 gmt-0 gmt0 greenwich uct universal utc z zulu";

/// The abbreviations of `PostgreSQL`'s `Default` set, one row per meaning.
const ABBREVIATIONS: &[(&[&str], ZoneAbbreviation)] = &[
    (&["acdt", "acsst", "cadt", "sadt"], Daylight(37_800)),
    (&["acst", "cast"], Standard(34_200)),
    (&["act", "cot", "est", "pet"], Standard(-18_000)),
    (&["acwst"], Standard(31_500)),
    (&["adt", "clst", "pyst"], Daylight(-10_800)),
    (&["aedt", "aesst"], Daylight(39_600)),
    (&["aest", "chut", "ddut", "ligt", "mpt", "pgt", "trut", "yapt"], Standard(36_000)),
    (&["aft"], Standard(16_200)),
    (&["akdt"], Daylight(-28_800)),
    (&["akst", "gamt"], Standard(-32_400)),
    (&["almst"], Daylight(25_200)),
    (&["almt", "bdt", "btt", "xjt"], Standard(21_600)),
    (&["amst"], Dynamic("Asia/Yerevan")),
    (&["amt", "ast", "bot"], Standard(-14_400)),
    (&["anast", "anat"], Dynamic("Asia/Anadyr")),
    (&["arst", "art"], Dynamic("America/Argentina/Buenos_Aires")),
    (&["awsst", "ulast", "wdt"], Daylight(32_400)),
    (&["awst", "bnt", "bort", "cct", "hkt", "myt", "pht"], Standard(28_800)),
    (&["azost", "egst"], Daylight(0)),
    (&["azot", "egt"], Standard(-3600)),
    (&["azst", "azt"], Dynamic("Asia/Baku")),
    (&["bdst", "cest", "cetdst", "mest", "mesz", "metdst"], Daylight(7200)),
    (&["bra", "brt", "gft", "pmst", "uyt", "wgt"], Standard(-10_800)),
    (&["brst", "pmdt", "uyst", "wgst"], Daylight(-7200)),
    (&["bst", "wetdst"], Daylight(3600)),
    (&["cdt"], Daylight(-18_000)),
    (&["cet", "met", "mez", "wat"], Standard(3600)),
    (&["chadt"], Daylight(49_500)),
    (&["chast"], Standard(45_900)),
    (&["ckt"], Dynamic("Pacific/Rarotonga")),
    (&["clt"], Dynamic("America/Santiago")),
    (&["cst", "galt"], Standard(-21_600)),
    (&["cxt", "ict", "wast"], Standard(25_200)),
    (&["davt"], Dynamic("Antarctica/Davis")),
    (&["easst", "east"], Dynamic("Pacific/Easter")),
    (&["eat", "fet"], Standard(10_800)),
    (&["edt"], Daylight(-14_400)),
    (&["eest", "eetdst", "idt"], Daylight(10_800)),
    (&["eet", "ist", "sast"], Standard(7200)),
    (&["fjst", "nzdt"], Daylight(46_800)),
    (&["fjt", "gilt", "mht", "nzst", "nzt", "tvt", "wakt", "wft"], Standard(43_200)),
    (&["fkst", "fkt"], Dynamic("Atlantic/Stanley")),
    (&["fnst"], Daylight(-3600)),
    (&["fnt"], Standard(-7200)),
    (&["gest", "get"], Dynamic("Asia/Tbilisi")),
    (&["gmt", "uct", "ut", "utc", "wet", "z", "zulu"], Standard(0)),
    (&["gyt"], Dynamic("America/Guyana")),
    (&["hst", "taht"], Standard(-36_000)),
    (&["iot"], Dynamic("Indian/Chagos")),
    (&["irkst", "irkt"], Dynamic("Asia/Irkutsk")),
    (&["irt"], Standard(12_600)),
    (&["jayt", "jst", "kst", "pwt"], Standard(32_400)),
    (&["kdt"], Daylight(36_000)),
    (&["kgst", "pkst", "uzst", "yekst"], Daylight(21_600)),
    (&["kgt"], Dynamic("Asia/Bishkek")),
    (&["kost"], Dynamic("Pacific/Kosrae")),
    (&["krast", "krat"], Dynamic("Asia/Krasnoyarsk")),
    (&["lhdt"], Dynamic("Australia/Lord_Howe")),
    (&["lhst"], Standard(37_800)),
    (&["lint"], Dynamic("Pacific/Kiritimati")),
    (&["lkt"], Dynamic("Asia/Colombo")),
    (&["magst", "magt"], Dynamic("Asia/Magadan")),
    (&["mart"], Standard(-34_200)),
    (&["mawt"], Dynamic("Antarctica/Mawson")),
    (&["mdt"], Daylight(-21_600)),
    (&["mmt"], Standard(23_400)),
    (&["msd"], Daylight(14_400)),
    (&["msk"], Dynamic("Europe/Moscow")),
    (&["mst"], Standard(-25_200)),
    (&["must"], Daylight(18_000)),
    (&["mut", "ret", "sct"], Standard(14_400)),
    (&["mvt", "pkt", "tft", "tjt", "uzt"], Standard(18_000)),
    (&["ndt"], Daylight(-9000)),
    (&["nft", "nst"], Standard(-12_600)),
    (&["novst", "novt"], Dynamic("Asia/Novosibirsk")),
    (&["npt"], Standard(20_700)),
    (&["nut"], Dynamic("Pacific/Niue")),
    (&["omsst", "omst"], Dynamic("Asia/Omsk")),
    (&["pdt"], Daylight(-25_200)),
    (&["petst", "pett"], Dynamic("Asia/Kamchatka")),
    (&["pont", "vut"], Standard(39_600)),
    (&["pst"], Standard(-28_800)),
    (&["pyt"], Dynamic("America/Asuncion")),
    (&["sgt"], Dynamic("Asia/Singapore")),
    (&["tkt"], Dynamic("Pacific/Fakaofo")),
    (&["tmt"], Dynamic("Asia/Ashgabat")),
    (&["tot"], Standard(46_800)),
    (&["ulat"], Dynamic("Asia/Ulaanbaatar")),
    (&["vet"], Dynamic("America/Caracas")),
    (&["vlast", "vlat"], Dynamic("Asia/Vladivostok")),
    (&["volt"], Dynamic("Europe/Volgograd")),
    (&["wadt"], Daylight(28_800)),
    (&["yakst", "yakt"], Dynamic("Asia/Yakutsk")),
    (&["yekt"], Dynamic("Asia/Yekaterinburg")),
];

pub(super) fn abbreviation(word: &str) -> Option<ZoneAbbreviation> {
    let (_, abbreviation) = ABBREVIATIONS.iter().find(|(names, _)| names.contains(&word))?;
    Some(*abbreviation)
}

/// Whether a lower-cased zone name always denotes UTC, whatever time-zone database is installed.
pub(super) fn is_utc_zone_name(name: &str) -> bool {
    UTC_ZONE_NAMES.split_ascii_whitespace().any(|utc_name| utc_name == name)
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
        let utc_names: Vec<&str> = UTC_ZONE_NAMES.split_ascii_whitespace().collect();
        assert!(utc_names.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(utc_names.len(), 19);
        for (names, abbreviation) in ABBREVIATIONS {
            if let Dynamic(zone) = abbreviation {
                assert!(ZoneRules::named(zone).is_some(), "{names:?} -> {zone}");
            }
        }
    }

    #[test]
    fn abbreviations_carry_offsets_east_of_utc() {
        assert_eq!(abbreviation("pst"), Some(Standard(-28_800)));
        assert_eq!(abbreviation("cest"), Some(Daylight(7_200)));
        assert_eq!(abbreviation("msk"), Some(Dynamic("Europe/Moscow")));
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
