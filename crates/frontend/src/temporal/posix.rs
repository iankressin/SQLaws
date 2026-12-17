use jiff::tz::TimeZone;

use super::numbers::{int_prefix, split_sign};
use super::rules::ZoneRules;
use super::session::UtcOffset;

const SECONDS_PER_MINUTE: i32 = 60;
const SECONDS_PER_HOUR: i32 = 3_600;
const MAX_POSIX_HOURS: i32 = 167;
const MAX_POSIX_MINUTES: i32 = 59;
const MAX_POSIX_SECONDS: i32 = 60;
const LONGEST_ZONE_NAME: usize = 255;
const DEFAULT_DST_RULES: &str = ",M3.2.0,M11.1.0";
const MAX_JIFF_OFFSET_SECONDS: i32 = 24 * SECONDS_PER_HOUR + 59 * SECONDS_PER_MINUTE + 59;

/// The rules of a POSIX `TZ` specification as `PostgreSQL`'s `tzparse` reads a zone name the
/// time-zone database does not know: `std offset [dst [offset]]`, where `std` and `dst` are runs
/// of characters other than digits, `,`, `-` and `+` (or any text inside `<...>`) and offsets
/// follow the POSIX sign convention, seconds WEST of UTC. Specifications with explicit
/// transition rules are not supported.
pub(super) fn zone_rules(spec: &str) -> Option<ZoneRules> {
    if spec.len() > LONGEST_ZONE_NAME || spec.starts_with(':') {
        return None;
    }
    let (_, after_standard) = skip_abbreviation(spec)?;
    let (standard_west, rest) = offset(after_standard)?;
    if rest.is_empty() {
        return Some(ZoneRules::Fixed(UtcOffset::from_seconds_east(-standard_west)));
    }
    let (daylight_name_length, rest) = skip_abbreviation(rest)?;
    if daylight_name_length == 0 {
        return None;
    }
    let (daylight_west, rest) =
        if rest.is_empty() { (standard_west - SECONDS_PER_HOUR, rest) } else { offset(rest)? };
    if !rest.is_empty() {
        return None;
    }
    // PostgreSQL: applies the US rules (second Sunday of March to first Sunday of November,
    // at 02:00 local time) to a POSIX zone that names a daylight-saving abbreviation but no
    // transition rules, in every year.
    let standard = jiff_offset(standard_west)?;
    let daylight = jiff_offset(daylight_west)?;
    let jiff_spec = format!("<STD>{standard}<DST>{daylight}{DEFAULT_DST_RULES}");
    TimeZone::posix(&jiff_spec).ok().map(ZoneRules::Named)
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
    let (negative, unsigned) = split_sign(text);
    let (hours, rest) = bounded_number(unsigned, MAX_POSIX_HOURS)?;
    let (minutes, rest) = colon_part(rest, MAX_POSIX_MINUTES)?;
    let (extra_seconds, rest) = colon_part(rest, MAX_POSIX_SECONDS)?;
    let seconds = hours * SECONDS_PER_HOUR + minutes * SECONDS_PER_MINUTE + extra_seconds;
    Some((if negative { -seconds } else { seconds }, rest))
}

fn colon_part(text: &str, max: i32) -> Option<(i32, &str)> {
    let Some(digits) = text.strip_prefix(':') else { return Some((0, text)) };
    bounded_number(digits, max)
}

fn bounded_number(text: &str, max: i32) -> Option<(i32, &str)> {
    if !text.starts_with(|character: char| character.is_ascii_digit()) {
        return None;
    }
    let (value, rest) = int_prefix(text).ok()?;
    (value <= max).then_some((value, rest))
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

    fn fixed(standard_west: i32) -> ZoneRules {
        ZoneRules::Fixed(UtcOffset::from_seconds_east(-standard_west))
    }

    fn daylight(offsets: &str) -> ZoneRules {
        ZoneRules::Named(TimeZone::posix(&format!("{offsets},M3.2.0,M11.1.0")).unwrap())
    }

    #[test]
    fn reads_postgres_posix_forms() {
        assert_eq!(zone_rules("UTC+05"), Some(fixed(18_000)));
        assert_eq!(zone_rules("utc-05:30"), Some(fixed(-19_800)));
        assert_eq!(zone_rules("FOO/BAR5"), Some(fixed(18_000)));
        assert_eq!(zone_rules("UTC+167"), Some(fixed(601_200)));
        assert_eq!(zone_rules("UTC+05:30:60"), Some(fixed(19_860)));
        assert_eq!(zone_rules("+5"), Some(fixed(18_000)));
        assert_eq!(zone_rules("EST5EDT"), Some(daylight("<STD>+05:00:00<DST>+04:00:00")));
        assert_eq!(zone_rules("EST5EDT4:30"), Some(daylight("<STD>+05:00:00<DST>+04:30:00")));
        assert_eq!(zone_rules("<+0330>-3:30"), Some(fixed(-12_600)));
        assert_eq!(zone_rules("<-03>3<-02>"), Some(daylight("<STD>+03:00:00<DST>+02:00:00")));
    }

    #[test]
    fn rejects_what_postgres_rejects_or_jiff_and_sqlws_do_not_support() {
        let specs = "UTC | UTC+168 | UTC+5: | UTC+5:60 | UTC+5:30:61 | ABC5DEF4X | <ABC5 | :UTC5 | -FOO \
                     | A5<> | A25B | EST5EDT,M3.2.0,M11.1.0";
        for spec in specs.split(" | ") {
            assert_eq!(zone_rules(spec), None, "{spec}");
        }
    }
}
