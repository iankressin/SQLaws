use super::decode::SpecialValue;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum Keyword {
    Special(SpecialValue),
    Now,
    Today,
    Tomorrow,
    Yesterday,
    Midnight,
    Month(u8),
    Weekday,
    Meridiem(Meridiem),
    Era(Era),
    DaylightSaving,
    Filler,
    Prefix(Prefix),
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum Meridiem {
    Am,
    Pm,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(super) enum Era {
    #[default]
    Ad,
    Bc,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum Prefix {
    Julian,
    Time,
    OtherUnit,
}

/// Looks up a lower-cased word among `PostgreSQL`'s built-in date/time keywords.
pub(super) fn lookup(word: &str) -> Option<Keyword> {
    let keyword = match word {
        "epoch" => Keyword::Special(SpecialValue::Epoch),
        "infinity" | "+infinity" => Keyword::Special(SpecialValue::Infinity),
        "-infinity" => Keyword::Special(SpecialValue::NegativeInfinity),
        "now" => Keyword::Now,
        "today" => Keyword::Today,
        "tomorrow" => Keyword::Tomorrow,
        "yesterday" => Keyword::Yesterday,
        "allballs" => Keyword::Midnight,
        "jan" | "january" => Keyword::Month(1),
        "feb" | "february" => Keyword::Month(2),
        "mar" | "march" => Keyword::Month(3),
        "apr" | "april" => Keyword::Month(4),
        "may" => Keyword::Month(5),
        "jun" | "june" => Keyword::Month(6),
        "jul" | "july" => Keyword::Month(7),
        "aug" | "august" => Keyword::Month(8),
        "sep" | "sept" | "september" => Keyword::Month(9),
        "oct" | "october" => Keyword::Month(10),
        "nov" | "november" => Keyword::Month(11),
        "dec" | "december" => Keyword::Month(12),
        "mon" | "monday" | "tue" | "tues" | "tuesday" | "wed" | "weds" | "wednesday" | "thu"
        | "thur" | "thurs" | "thursday" | "fri" | "friday" | "sat" | "saturday" | "sun"
        | "sunday" => Keyword::Weekday,
        "am" => Keyword::Meridiem(Meridiem::Am),
        "pm" => Keyword::Meridiem(Meridiem::Pm),
        "ad" => Keyword::Era(Era::Ad),
        "bc" => Keyword::Era(Era::Bc),
        "dst" => Keyword::DaylightSaving,
        "at" | "on" => Keyword::Filler,
        "j" | "jd" | "julian" => Keyword::Prefix(Prefix::Julian),
        "t" => Keyword::Prefix(Prefix::Time),
        "y" | "m" | "d" | "h" | "mm" | "s" | "dow" | "doy" | "isodow" | "isoyear" => {
            Keyword::Prefix(Prefix::OtherUnit)
        }
        _ => return None,
    };
    Some(keyword)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_keywords_exactly() {
        assert_eq!(lookup("sept"), Some(Keyword::Month(9)));
        assert_eq!(lookup("-infinity"), Some(Keyword::Special(SpecialValue::NegativeInfinity)));
        assert_eq!(lookup("septembe"), None);
        assert_eq!(lookup("septembers"), None);
    }
}
