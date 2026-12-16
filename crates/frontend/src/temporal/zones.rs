use super::numbers::int_prefix;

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

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum OffsetError {
    Malformed,
    OutOfRange,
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

const ABBREVIATIONS: &[(&str, ZoneAbbreviation)] = &[
    ("acdt", ZoneAbbreviation::Daylight(37_800)),
    ("acsst", ZoneAbbreviation::Daylight(37_800)),
    ("acst", ZoneAbbreviation::Standard(34_200)),
    ("act", ZoneAbbreviation::Standard(-18_000)),
    ("acwst", ZoneAbbreviation::Standard(31_500)),
    ("adt", ZoneAbbreviation::Daylight(-10_800)),
    ("aedt", ZoneAbbreviation::Daylight(39_600)),
    ("aesst", ZoneAbbreviation::Daylight(39_600)),
    ("aest", ZoneAbbreviation::Standard(36_000)),
    ("aft", ZoneAbbreviation::Standard(16_200)),
    ("akdt", ZoneAbbreviation::Daylight(-28_800)),
    ("akst", ZoneAbbreviation::Standard(-32_400)),
    ("almst", ZoneAbbreviation::Daylight(25_200)),
    ("almt", ZoneAbbreviation::Standard(21_600)),
    ("amst", ZoneAbbreviation::Dynamic("Asia/Yerevan")),
    ("amt", ZoneAbbreviation::Standard(-14_400)),
    ("anast", ZoneAbbreviation::Dynamic("Asia/Anadyr")),
    ("anat", ZoneAbbreviation::Dynamic("Asia/Anadyr")),
    ("arst", ZoneAbbreviation::Dynamic("America/Argentina/Buenos_Aires")),
    ("art", ZoneAbbreviation::Dynamic("America/Argentina/Buenos_Aires")),
    ("ast", ZoneAbbreviation::Standard(-14_400)),
    ("awsst", ZoneAbbreviation::Daylight(32_400)),
    ("awst", ZoneAbbreviation::Standard(28_800)),
    ("azost", ZoneAbbreviation::Daylight(0)),
    ("azot", ZoneAbbreviation::Standard(-3600)),
    ("azst", ZoneAbbreviation::Dynamic("Asia/Baku")),
    ("azt", ZoneAbbreviation::Dynamic("Asia/Baku")),
    ("bdst", ZoneAbbreviation::Daylight(7200)),
    ("bdt", ZoneAbbreviation::Standard(21_600)),
    ("bnt", ZoneAbbreviation::Standard(28_800)),
    ("bort", ZoneAbbreviation::Standard(28_800)),
    ("bot", ZoneAbbreviation::Standard(-14_400)),
    ("bra", ZoneAbbreviation::Standard(-10_800)),
    ("brst", ZoneAbbreviation::Daylight(-7200)),
    ("brt", ZoneAbbreviation::Standard(-10_800)),
    ("bst", ZoneAbbreviation::Daylight(3600)),
    ("btt", ZoneAbbreviation::Standard(21_600)),
    ("cadt", ZoneAbbreviation::Daylight(37_800)),
    ("cast", ZoneAbbreviation::Standard(34_200)),
    ("cct", ZoneAbbreviation::Standard(28_800)),
    ("cdt", ZoneAbbreviation::Daylight(-18_000)),
    ("cest", ZoneAbbreviation::Daylight(7200)),
    ("cet", ZoneAbbreviation::Standard(3600)),
    ("cetdst", ZoneAbbreviation::Daylight(7200)),
    ("chadt", ZoneAbbreviation::Daylight(49_500)),
    ("chast", ZoneAbbreviation::Standard(45_900)),
    ("chut", ZoneAbbreviation::Standard(36_000)),
    ("ckt", ZoneAbbreviation::Dynamic("Pacific/Rarotonga")),
    ("clst", ZoneAbbreviation::Daylight(-10_800)),
    ("clt", ZoneAbbreviation::Dynamic("America/Santiago")),
    ("cot", ZoneAbbreviation::Standard(-18_000)),
    ("cst", ZoneAbbreviation::Standard(-21_600)),
    ("cxt", ZoneAbbreviation::Standard(25_200)),
    ("davt", ZoneAbbreviation::Dynamic("Antarctica/Davis")),
    ("ddut", ZoneAbbreviation::Standard(36_000)),
    ("easst", ZoneAbbreviation::Dynamic("Pacific/Easter")),
    ("east", ZoneAbbreviation::Dynamic("Pacific/Easter")),
    ("eat", ZoneAbbreviation::Standard(10_800)),
    ("edt", ZoneAbbreviation::Daylight(-14_400)),
    ("eest", ZoneAbbreviation::Daylight(10_800)),
    ("eet", ZoneAbbreviation::Standard(7200)),
    ("eetdst", ZoneAbbreviation::Daylight(10_800)),
    ("egst", ZoneAbbreviation::Daylight(0)),
    ("egt", ZoneAbbreviation::Standard(-3600)),
    ("est", ZoneAbbreviation::Standard(-18_000)),
    ("fet", ZoneAbbreviation::Standard(10_800)),
    ("fjst", ZoneAbbreviation::Daylight(46_800)),
    ("fjt", ZoneAbbreviation::Standard(43_200)),
    ("fkst", ZoneAbbreviation::Dynamic("Atlantic/Stanley")),
    ("fkt", ZoneAbbreviation::Dynamic("Atlantic/Stanley")),
    ("fnst", ZoneAbbreviation::Daylight(-3600)),
    ("fnt", ZoneAbbreviation::Standard(-7200)),
    ("galt", ZoneAbbreviation::Standard(-21_600)),
    ("gamt", ZoneAbbreviation::Standard(-32_400)),
    ("gest", ZoneAbbreviation::Dynamic("Asia/Tbilisi")),
    ("get", ZoneAbbreviation::Dynamic("Asia/Tbilisi")),
    ("gft", ZoneAbbreviation::Standard(-10_800)),
    ("gilt", ZoneAbbreviation::Standard(43_200)),
    ("gmt", ZoneAbbreviation::Standard(0)),
    ("gyt", ZoneAbbreviation::Dynamic("America/Guyana")),
    ("hkt", ZoneAbbreviation::Standard(28_800)),
    ("hst", ZoneAbbreviation::Standard(-36_000)),
    ("ict", ZoneAbbreviation::Standard(25_200)),
    ("idt", ZoneAbbreviation::Daylight(10_800)),
    ("iot", ZoneAbbreviation::Dynamic("Indian/Chagos")),
    ("irkst", ZoneAbbreviation::Dynamic("Asia/Irkutsk")),
    ("irkt", ZoneAbbreviation::Dynamic("Asia/Irkutsk")),
    ("irt", ZoneAbbreviation::Standard(12_600)),
    ("ist", ZoneAbbreviation::Standard(7200)),
    ("jayt", ZoneAbbreviation::Standard(32_400)),
    ("jst", ZoneAbbreviation::Standard(32_400)),
    ("kdt", ZoneAbbreviation::Daylight(36_000)),
    ("kgst", ZoneAbbreviation::Daylight(21_600)),
    ("kgt", ZoneAbbreviation::Dynamic("Asia/Bishkek")),
    ("kost", ZoneAbbreviation::Dynamic("Pacific/Kosrae")),
    ("krast", ZoneAbbreviation::Dynamic("Asia/Krasnoyarsk")),
    ("krat", ZoneAbbreviation::Dynamic("Asia/Krasnoyarsk")),
    ("kst", ZoneAbbreviation::Standard(32_400)),
    ("lhdt", ZoneAbbreviation::Dynamic("Australia/Lord_Howe")),
    ("lhst", ZoneAbbreviation::Standard(37_800)),
    ("ligt", ZoneAbbreviation::Standard(36_000)),
    ("lint", ZoneAbbreviation::Dynamic("Pacific/Kiritimati")),
    ("lkt", ZoneAbbreviation::Dynamic("Asia/Colombo")),
    ("magst", ZoneAbbreviation::Dynamic("Asia/Magadan")),
    ("magt", ZoneAbbreviation::Dynamic("Asia/Magadan")),
    ("mart", ZoneAbbreviation::Standard(-34_200)),
    ("mawt", ZoneAbbreviation::Dynamic("Antarctica/Mawson")),
    ("mdt", ZoneAbbreviation::Daylight(-21_600)),
    ("mest", ZoneAbbreviation::Daylight(7200)),
    ("mesz", ZoneAbbreviation::Daylight(7200)),
    ("met", ZoneAbbreviation::Standard(3600)),
    ("metdst", ZoneAbbreviation::Daylight(7200)),
    ("mez", ZoneAbbreviation::Standard(3600)),
    ("mht", ZoneAbbreviation::Standard(43_200)),
    ("mmt", ZoneAbbreviation::Standard(23_400)),
    ("mpt", ZoneAbbreviation::Standard(36_000)),
    ("msd", ZoneAbbreviation::Daylight(14_400)),
    ("msk", ZoneAbbreviation::Dynamic("Europe/Moscow")),
    ("mst", ZoneAbbreviation::Standard(-25_200)),
    ("must", ZoneAbbreviation::Daylight(18_000)),
    ("mut", ZoneAbbreviation::Standard(14_400)),
    ("mvt", ZoneAbbreviation::Standard(18_000)),
    ("myt", ZoneAbbreviation::Standard(28_800)),
    ("ndt", ZoneAbbreviation::Daylight(-9000)),
    ("nft", ZoneAbbreviation::Standard(-12_600)),
    ("novst", ZoneAbbreviation::Dynamic("Asia/Novosibirsk")),
    ("novt", ZoneAbbreviation::Dynamic("Asia/Novosibirsk")),
    ("npt", ZoneAbbreviation::Standard(20_700)),
    ("nst", ZoneAbbreviation::Standard(-12_600)),
    ("nut", ZoneAbbreviation::Dynamic("Pacific/Niue")),
    ("nzdt", ZoneAbbreviation::Daylight(46_800)),
    ("nzst", ZoneAbbreviation::Standard(43_200)),
    ("nzt", ZoneAbbreviation::Standard(43_200)),
    ("omsst", ZoneAbbreviation::Dynamic("Asia/Omsk")),
    ("omst", ZoneAbbreviation::Dynamic("Asia/Omsk")),
    ("pdt", ZoneAbbreviation::Daylight(-25_200)),
    ("pet", ZoneAbbreviation::Standard(-18_000)),
    ("petst", ZoneAbbreviation::Dynamic("Asia/Kamchatka")),
    ("pett", ZoneAbbreviation::Dynamic("Asia/Kamchatka")),
    ("pgt", ZoneAbbreviation::Standard(36_000)),
    ("pht", ZoneAbbreviation::Standard(28_800)),
    ("pkst", ZoneAbbreviation::Daylight(21_600)),
    ("pkt", ZoneAbbreviation::Standard(18_000)),
    ("pmdt", ZoneAbbreviation::Daylight(-7200)),
    ("pmst", ZoneAbbreviation::Standard(-10_800)),
    ("pont", ZoneAbbreviation::Standard(39_600)),
    ("pst", ZoneAbbreviation::Standard(-28_800)),
    ("pwt", ZoneAbbreviation::Standard(32_400)),
    ("pyst", ZoneAbbreviation::Daylight(-10_800)),
    ("pyt", ZoneAbbreviation::Dynamic("America/Asuncion")),
    ("ret", ZoneAbbreviation::Standard(14_400)),
    ("sadt", ZoneAbbreviation::Daylight(37_800)),
    ("sast", ZoneAbbreviation::Standard(7200)),
    ("sct", ZoneAbbreviation::Standard(14_400)),
    ("sgt", ZoneAbbreviation::Dynamic("Asia/Singapore")),
    ("taht", ZoneAbbreviation::Standard(-36_000)),
    ("tft", ZoneAbbreviation::Standard(18_000)),
    ("tjt", ZoneAbbreviation::Standard(18_000)),
    ("tkt", ZoneAbbreviation::Dynamic("Pacific/Fakaofo")),
    ("tmt", ZoneAbbreviation::Dynamic("Asia/Ashgabat")),
    ("tot", ZoneAbbreviation::Standard(46_800)),
    ("trut", ZoneAbbreviation::Standard(36_000)),
    ("tvt", ZoneAbbreviation::Standard(43_200)),
    ("uct", ZoneAbbreviation::Standard(0)),
    ("ulast", ZoneAbbreviation::Daylight(32_400)),
    ("ulat", ZoneAbbreviation::Dynamic("Asia/Ulaanbaatar")),
    ("ut", ZoneAbbreviation::Standard(0)),
    ("utc", ZoneAbbreviation::Standard(0)),
    ("uyst", ZoneAbbreviation::Daylight(-7200)),
    ("uyt", ZoneAbbreviation::Standard(-10_800)),
    ("uzst", ZoneAbbreviation::Daylight(21_600)),
    ("uzt", ZoneAbbreviation::Standard(18_000)),
    ("vet", ZoneAbbreviation::Dynamic("America/Caracas")),
    ("vlast", ZoneAbbreviation::Dynamic("Asia/Vladivostok")),
    ("vlat", ZoneAbbreviation::Dynamic("Asia/Vladivostok")),
    ("volt", ZoneAbbreviation::Dynamic("Europe/Volgograd")),
    ("vut", ZoneAbbreviation::Standard(39_600)),
    ("wadt", ZoneAbbreviation::Daylight(28_800)),
    ("wakt", ZoneAbbreviation::Standard(43_200)),
    ("wast", ZoneAbbreviation::Standard(25_200)),
    ("wat", ZoneAbbreviation::Standard(3600)),
    ("wdt", ZoneAbbreviation::Daylight(32_400)),
    ("wet", ZoneAbbreviation::Standard(0)),
    ("wetdst", ZoneAbbreviation::Daylight(3600)),
    ("wft", ZoneAbbreviation::Standard(43_200)),
    ("wgst", ZoneAbbreviation::Daylight(-7200)),
    ("wgt", ZoneAbbreviation::Standard(-10_800)),
    ("xjt", ZoneAbbreviation::Standard(21_600)),
    ("yakst", ZoneAbbreviation::Dynamic("Asia/Yakutsk")),
    ("yakt", ZoneAbbreviation::Dynamic("Asia/Yakutsk")),
    ("yapt", ZoneAbbreviation::Standard(36_000)),
    ("yekst", ZoneAbbreviation::Daylight(21_600)),
    ("yekt", ZoneAbbreviation::Dynamic("Asia/Yekaterinburg")),
    ("z", ZoneAbbreviation::Standard(0)),
    ("zulu", ZoneAbbreviation::Standard(0)),
];

pub(super) fn abbreviation(word: &str) -> Option<ZoneAbbreviation> {
    let index = ABBREVIATIONS.binary_search_by(|(name, _)| (*name).cmp(word)).ok()?;
    ABBREVIATIONS.get(index).map(|(_, abbreviation)| *abbreviation)
}

/// Whether a lower-cased zone name always denotes UTC, whatever time-zone database is installed.
pub(super) fn is_utc_zone_name(name: &str) -> bool {
    UTC_ZONE_NAMES.binary_search(&name).is_ok()
}

/// Reads a signed numeric UTC offset (`-8`, `-0800`, `+05:30`, `+05:30:15`) into seconds east of
/// UTC. Hours run to 15, and four or more characters without a colon are `hhmm`.
pub(super) fn parse_numeric_offset(text: &str) -> Result<i32, OffsetError> {
    let (negative, digits) = match (text.strip_prefix('-'), text.strip_prefix('+')) {
        (Some(digits), _) => (true, digits),
        (None, Some(digits)) => (false, digits),
        (None, None) => return Err(OffsetError::Malformed),
    };
    let (parts, rest) = offset_parts(digits, text.len())?;
    let [hours, minutes, seconds] = parts;
    let in_range = (0..=MAX_OFFSET_HOURS).contains(&hours)
        && (0..MINUTES_PER_HOUR).contains(&minutes)
        && (0..SECONDS_PER_MINUTE).contains(&seconds);
    if !in_range {
        return Err(OffsetError::OutOfRange);
    }
    if !rest.is_empty() {
        return Err(OffsetError::Malformed);
    }
    let magnitude = (hours * MINUTES_PER_HOUR + minutes) * SECONDS_PER_MINUTE + seconds;
    Ok(if negative { -magnitude } else { magnitude })
}

fn offset_parts(digits: &str, signed_length: usize) -> Result<([i32; 3], &str), OffsetError> {
    let (hours, rest) = int_prefix(digits).map_err(|_| OffsetError::OutOfRange)?;
    let Some(after_hours) = rest.strip_prefix(':') else {
        if rest.is_empty() && signed_length > 3 {
            return Ok(([hours / 100, hours % 100, 0], rest));
        }
        return Ok(([hours, 0, 0], rest));
    };
    let (minutes, rest) = int_prefix(after_hours).map_err(|_| OffsetError::OutOfRange)?;
    let Some(after_minutes) = rest.strip_prefix(':') else {
        return Ok(([hours, minutes, 0], rest));
    };
    let (seconds, rest) = int_prefix(after_minutes).map_err(|_| OffsetError::OutOfRange)?;
    Ok(([hours, minutes, seconds], rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temporal::rules::ZoneRules;

    #[test]
    fn tables_are_strictly_sorted_and_dynamic_abbreviations_name_bundled_zones() {
        assert!(ABBREVIATIONS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(UTC_ZONE_NAMES.windows(2).all(|pair| pair[0] < pair[1]));
        for (name, abbreviation) in ABBREVIATIONS {
            if let ZoneAbbreviation::Dynamic(zone) = abbreviation {
                assert!(ZoneRules::named(zone).is_some(), "{name} -> {zone}");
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
        assert_eq!(parse_numeric_offset("+053015"), Err(OffsetError::OutOfRange));
        assert_eq!(parse_numeric_offset("+16"), Err(OffsetError::OutOfRange));
        assert_eq!(parse_numeric_offset("+05.5"), Err(OffsetError::Malformed));
        assert_eq!(parse_numeric_offset("08"), Err(OffsetError::Malformed));
    }
}
