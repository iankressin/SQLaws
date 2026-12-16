const SECONDS_PER_MINUTE: i32 = 60;
const SECONDS_PER_HOUR: i32 = 3_600;
const MAX_POSIX_HOURS: i32 = 167;
const MAX_POSIX_MINUTES: i32 = 59;
const MAX_POSIX_SECONDS: i32 = 60;
const LONGEST_ZONE_NAME: usize = 255;
const DEFAULT_DST_RULES: &str = ",M3.2.0,M11.1.0";
const MAX_JIFF_OFFSET_SECONDS: i32 = 24 * SECONDS_PER_HOUR + 59 * SECONDS_PER_MINUTE + 59;

/// A POSIX `TZ` specification as `PostgreSQL`'s `tzparse` reads a zone name the time-zone
/// database does not know: a standard-time offset and, optionally, a daylight-saving offset.
/// Offsets follow the POSIX sign convention, seconds WEST of UTC.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) struct PosixZone {
    pub(super) standard_west: i32,
    pub(super) daylight_west: Option<i32>,
}

/// Reads `std offset [dst [offset]]`, where `std` and `dst` are runs of characters other than
/// digits, `,`, `-` and `+` (or any text inside `<...>`). Specifications with explicit
/// transition rules are not supported.
pub(super) fn parse(spec: &str) -> Option<PosixZone> {
    if spec.len() > LONGEST_ZONE_NAME || spec.starts_with(':') {
        return None;
    }
    let after_standard = skip_abbreviation(spec)?.1;
    if after_standard.is_empty() {
        return None;
    }
    let (standard_west, rest) = offset(after_standard)?;
    if rest.is_empty() {
        return Some(PosixZone { standard_west, daylight_west: None });
    }
    let (daylight_name_length, rest) = skip_abbreviation(rest)?;
    if daylight_name_length == 0 {
        return None;
    }
    let (daylight_west, rest) = if rest.is_empty() || rest.starts_with([',', ';']) {
        (standard_west - SECONDS_PER_HOUR, rest)
    } else {
        offset(rest)?
    };
    rest.is_empty().then_some(PosixZone { standard_west, daylight_west: Some(daylight_west) })
}

impl PosixZone {
    // PostgreSQL applies the US rules (second Sunday of March to first Sunday of November,
    // at 02:00 local time) to a POSIX zone that names a daylight-saving abbreviation but no
    // transition rules, in every year.
    pub(super) fn jiff_spec(self) -> Option<String> {
        let daylight_west = self.daylight_west?;
        let standard = jiff_offset(self.standard_west)?;
        let daylight = jiff_offset(daylight_west)?;
        Some(format!("<STD>{standard}<DST>{daylight}{DEFAULT_DST_RULES}"))
    }
}

fn skip_abbreviation(text: &str) -> Option<(usize, &str)> {
    if let Some(quoted) = text.strip_prefix('<') {
        let (name, rest) = quoted.split_once('>')?;
        return Some((name.len(), rest));
    }
    let length = text
        .find(|character: char| character.is_ascii_digit() || matches!(character, ',' | '-' | '+'))
        .unwrap_or(text.len());
    Some((length, text.get(length..)?))
}

fn offset(text: &str) -> Option<(i32, &str)> {
    let (negative, unsigned) = match (text.strip_prefix('-'), text.strip_prefix('+')) {
        (Some(unsigned), _) => (true, unsigned),
        (None, Some(unsigned)) => (false, unsigned),
        (None, None) => (false, text),
    };
    let (hours, rest) = bounded_number(unsigned, MAX_POSIX_HOURS)?;
    let mut seconds = hours * SECONDS_PER_HOUR;
    let Some(after_hours) = rest.strip_prefix(':') else {
        return Some((if negative { -seconds } else { seconds }, rest));
    };
    let (minutes, rest) = bounded_number(after_hours, MAX_POSIX_MINUTES)?;
    seconds += minutes * SECONDS_PER_MINUTE;
    let rest = match rest.strip_prefix(':') {
        Some(after_minutes) => {
            let (extra, rest) = bounded_number(after_minutes, MAX_POSIX_SECONDS)?;
            seconds += extra;
            rest
        }
        None => rest,
    };
    Some((if negative { -seconds } else { seconds }, rest))
}

fn bounded_number(text: &str, max: i32) -> Option<(i32, &str)> {
    let digits = text.find(|character: char| !character.is_ascii_digit()).unwrap_or(text.len());
    if digits == 0 {
        return None;
    }
    let (number, rest) = text.split_at_checked(digits)?;
    let mut value: i32 = 0;
    for digit in number.bytes() {
        value = value * 10 + i32::from(digit - b'0');
        if value > max {
            return None;
        }
    }
    Some((value, rest))
}

fn jiff_offset(seconds_west: i32) -> Option<String> {
    let magnitude = seconds_west.abs();
    if magnitude > MAX_JIFF_OFFSET_SECONDS {
        return None;
    }
    let sign = if seconds_west < 0 { '-' } else { '+' };
    let (hours, minutes, seconds) = (
        magnitude / SECONDS_PER_HOUR,
        magnitude % SECONDS_PER_HOUR / SECONDS_PER_MINUTE,
        magnitude % SECONDS_PER_MINUTE,
    );
    Some(format!("{sign}{hours:02}:{minutes:02}:{seconds:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn zone(standard_west: i32, daylight_west: Option<i32>) -> PosixZone {
        PosixZone { standard_west, daylight_west }
    }

    #[test]
    fn reads_postgres_posix_forms() {
        assert_eq!(parse("UTC+05"), Some(zone(18_000, None)));
        assert_eq!(parse("utc-05:30"), Some(zone(-19_800, None)));
        assert_eq!(parse("FOO/BAR5"), Some(zone(18_000, None)));
        assert_eq!(parse("UTC+167"), Some(zone(601_200, None)));
        assert_eq!(parse("UTC+05:30:60"), Some(zone(19_860, None)));
        assert_eq!(parse("+5"), Some(zone(18_000, None)));
        assert_eq!(parse("EST5EDT"), Some(zone(18_000, Some(14_400))));
        assert_eq!(parse("EST5EDT4:30"), Some(zone(18_000, Some(16_200))));
        assert_eq!(parse("<+0330>-3:30"), Some(zone(-12_600, None)));
        assert_eq!(parse("<-03>3<-02>"), Some(zone(10_800, Some(7_200))));
    }

    #[test]
    fn rejects_what_postgres_rejects_or_sqlws_does_not_support() {
        for spec in [
            "UTC",
            "UTC+168",
            "UTC+5:",
            "UTC+5:60",
            "UTC+5:30:61",
            "ABC5DEF4X",
            "<ABC5",
            ":UTC5",
            "EST5EDT,M3.2.0,M11.1.0",
            "-FOO",
            "A5<>",
        ] {
            assert_eq!(parse(spec), None, "{spec}");
        }
    }

    #[test]
    fn hands_daylight_zones_to_jiff_with_the_default_rules() {
        let spec = parse("EST5EDT").and_then(PosixZone::jiff_spec);
        assert_eq!(spec.as_deref(), Some("<STD>+05:00:00<DST>+04:00:00,M3.2.0,M11.1.0"));
        assert_eq!(parse("UTC+05").and_then(PosixZone::jiff_spec), None);
        assert_eq!(parse("A25B").and_then(PosixZone::jiff_spec), None);
    }
}
