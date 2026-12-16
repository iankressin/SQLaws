#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum Keyword {
    Reserved(Reserved),
    Month(u8),
    Weekday,
    Meridiem(Meridiem),
    Era(Era),
    DaylightSaving,
    Filler,
    Unit(Unit),
    TimeMarker,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum Reserved {
    Epoch,
    Infinity,
    NegativeInfinity,
    Now,
    Today,
    Tomorrow,
    Yesterday,
    Midnight,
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
pub(super) enum Unit {
    Julian,
    Other,
}

const KEYWORDS: &[(&str, Keyword)] = &[
    ("+infinity", Keyword::Reserved(Reserved::Infinity)),
    ("-infinity", Keyword::Reserved(Reserved::NegativeInfinity)),
    ("ad", Keyword::Era(Era::Ad)),
    ("allballs", Keyword::Reserved(Reserved::Midnight)),
    ("am", Keyword::Meridiem(Meridiem::Am)),
    ("apr", Keyword::Month(4)),
    ("april", Keyword::Month(4)),
    ("at", Keyword::Filler),
    ("aug", Keyword::Month(8)),
    ("august", Keyword::Month(8)),
    ("bc", Keyword::Era(Era::Bc)),
    ("d", Keyword::Unit(Unit::Other)),
    ("dec", Keyword::Month(12)),
    ("december", Keyword::Month(12)),
    ("dow", Keyword::Unit(Unit::Other)),
    ("doy", Keyword::Unit(Unit::Other)),
    ("dst", Keyword::DaylightSaving),
    ("epoch", Keyword::Reserved(Reserved::Epoch)),
    ("feb", Keyword::Month(2)),
    ("february", Keyword::Month(2)),
    ("fri", Keyword::Weekday),
    ("friday", Keyword::Weekday),
    ("h", Keyword::Unit(Unit::Other)),
    ("infinity", Keyword::Reserved(Reserved::Infinity)),
    ("isodow", Keyword::Unit(Unit::Other)),
    ("isoyear", Keyword::Unit(Unit::Other)),
    ("j", Keyword::Unit(Unit::Julian)),
    ("jan", Keyword::Month(1)),
    ("january", Keyword::Month(1)),
    ("jd", Keyword::Unit(Unit::Julian)),
    ("jul", Keyword::Month(7)),
    ("julian", Keyword::Unit(Unit::Julian)),
    ("july", Keyword::Month(7)),
    ("jun", Keyword::Month(6)),
    ("june", Keyword::Month(6)),
    ("m", Keyword::Unit(Unit::Other)),
    ("mar", Keyword::Month(3)),
    ("march", Keyword::Month(3)),
    ("may", Keyword::Month(5)),
    ("mm", Keyword::Unit(Unit::Other)),
    ("mon", Keyword::Weekday),
    ("monday", Keyword::Weekday),
    ("nov", Keyword::Month(11)),
    ("november", Keyword::Month(11)),
    ("now", Keyword::Reserved(Reserved::Now)),
    ("oct", Keyword::Month(10)),
    ("october", Keyword::Month(10)),
    ("on", Keyword::Filler),
    ("pm", Keyword::Meridiem(Meridiem::Pm)),
    ("s", Keyword::Unit(Unit::Other)),
    ("sat", Keyword::Weekday),
    ("saturday", Keyword::Weekday),
    ("sep", Keyword::Month(9)),
    ("sept", Keyword::Month(9)),
    ("september", Keyword::Month(9)),
    ("sun", Keyword::Weekday),
    ("sunday", Keyword::Weekday),
    ("t", Keyword::TimeMarker),
    ("thu", Keyword::Weekday),
    ("thur", Keyword::Weekday),
    ("thurs", Keyword::Weekday),
    ("thursday", Keyword::Weekday),
    ("today", Keyword::Reserved(Reserved::Today)),
    ("tomorrow", Keyword::Reserved(Reserved::Tomorrow)),
    ("tue", Keyword::Weekday),
    ("tues", Keyword::Weekday),
    ("tuesday", Keyword::Weekday),
    ("wed", Keyword::Weekday),
    ("wednesday", Keyword::Weekday),
    ("weds", Keyword::Weekday),
    ("y", Keyword::Unit(Unit::Other)),
    ("yesterday", Keyword::Reserved(Reserved::Yesterday)),
];

/// Looks up a lower-cased word among `PostgreSQL`'s built-in date/time keywords.
pub(super) fn lookup(word: &str) -> Option<Keyword> {
    let index = KEYWORDS.binary_search_by(|(name, _)| (*name).cmp(word)).ok()?;
    KEYWORDS.get(index).map(|(_, keyword)| *keyword)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_strictly_sorted() {
        assert!(KEYWORDS.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }

    #[test]
    fn finds_keywords_exactly() {
        assert_eq!(lookup("sept"), Some(Keyword::Month(9)));
        assert_eq!(lookup("-infinity"), Some(Keyword::Reserved(Reserved::NegativeInfinity)));
        assert_eq!(lookup("septembe"), None);
        assert_eq!(lookup("septembers"), None);
    }
}
