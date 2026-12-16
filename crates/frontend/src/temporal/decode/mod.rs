mod clock;
mod mask;
mod numeric;
mod words;

use super::DateOrder;
use super::calendar::{self, YearMonthDay};
use super::fields::{Field, FieldKind};
use super::keywords::{Era, Meridiem};
use super::numbers::int_prefix;
use super::rules::ZoneRules;
use super::zones::{self, OffsetError};

pub(super) use clock::TimeOfDay;
use mask::FieldMask;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DecodeError {
    Malformed,
    FieldOutOfRange,
    OffsetOutOfRange,
    UnknownTimeZone { name: String },
    ReadsClock,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum SpecialValue {
    Epoch,
    Infinity,
    NegativeInfinity,
}

/// The zone a literal names, before it is applied.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum InputZone {
    Session,
    Fixed { seconds_east: i32 },
    Named { zone: ZoneRules },
    Abbreviated { abbreviation: String, zone: ZoneRules },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct CivilInput {
    pub(super) date: YearMonthDay,
    pub(super) time: TimeOfDay,
    pub(super) zone: InputZone,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Decoded {
    Special(SpecialValue),
    Civil(CivilInput),
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Prefix {
    Julian,
    Time,
    OtherUnit,
}

/// How the year was written, which decides how `PostgreSQL` normalises it.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
enum YearStyle {
    #[default]
    Written,
    TwoDigit,
    Astronomical,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ZoneName {
    Named(ZoneRules),
    Abbreviated { abbreviation: String, zone: ZoneRules },
}

#[derive(Copy, Clone, Debug, Default)]
struct BrokenDown {
    year: i64,
    month: i64,
    day: i64,
    day_of_year: i64,
    time: TimeOfDay,
}

#[derive(Debug, Default)]
struct Decoder {
    order: DateOrder,
    seen: FieldMask,
    prefix: Option<Prefix>,
    tm: BrokenDown,
    offset_east: i32,
    zone_name: Option<ZoneName>,
    meridiem: Option<Meridiem>,
    era: Era,
    text_month: bool,
    year_style: YearStyle,
    special: Option<SpecialValue>,
    reads_clock: bool,
}

/// Interprets the fields of one literal the way `PostgreSQL`'s `DecodeDateTime` does for
/// `date`, `timestamp` and `timestamptz` input.
pub(super) fn decode(fields: &[Field], order: DateOrder) -> Result<Decoded, DecodeError> {
    let mut decoder = Decoder { order, ..Decoder::default() };
    for field in fields {
        decoder.field(field)?;
    }
    decoder.finish()
}

const fn expand_two_digit_year(year: i64) -> i64 {
    match year {
        0..70 => year + 2000,
        70..100 => year + 1900,
        _ => year,
    }
}

fn offset_seconds_east(text: &str) -> Result<i32, DecodeError> {
    zones::parse_numeric_offset(text).map_err(|error| match error {
        OffsetError::Malformed => DecodeError::Malformed,
        OffsetError::OutOfRange => DecodeError::OffsetOutOfRange,
    })
}

impl Decoder {
    fn field(&mut self, field: &Field) -> Result<(), DecodeError> {
        let text = field.text.as_str();
        let claimed = match field.kind {
            FieldKind::Date => self.date_field(text)?,
            FieldKind::Time => self.time_field(text)?,
            FieldKind::SignedNumber => self.offset_field(text)?,
            FieldKind::Number => self.number_field(text)?,
            FieldKind::Word | FieldKind::SignedWord => self.word_field(text)?,
        };
        self.seen.claim(claimed)
    }

    /// A punctuated field is a date until month and day are known; after that it is a zone name
    /// (`America/New_York`) or a run-together time with a trailing offset (`101112-08`).
    fn date_field(&mut self, text: &str) -> Result<FieldMask, DecodeError> {
        if self.prefix == Some(Prefix::Julian) {
            return self.julian_day_with_offset(text);
        }
        if self.prefix.is_some() {
            return self.time_with_offset(text);
        }
        if !self.seen.contains(FieldMask::MONTH | FieldMask::DAY) {
            return self.date_string(text, self.seen);
        }
        if text.starts_with(|character: char| character.is_ascii_digit()) {
            return self.time_with_offset(text);
        }
        let zone = ZoneRules::named(text)
            .ok_or_else(|| DecodeError::UnknownTimeZone { name: text.to_owned() })?;
        self.zone_name = Some(ZoneName::Named(zone));
        Ok(FieldMask::ZONE)
    }

    fn time_with_offset(&mut self, text: &str) -> Result<FieldMask, DecodeError> {
        self.take_time_prefix()?;
        if self.seen.contains(FieldMask::TIME) {
            return Err(DecodeError::Malformed);
        }
        let Some((digits, offset)) = text.find('-').and_then(|dash| text.split_at_checked(dash))
        else {
            return Err(DecodeError::Malformed);
        };
        self.offset_east = offset_seconds_east(offset)?;
        Ok(self.concatenated(digits, self.seen)? | FieldMask::ZONE)
    }

    fn julian_day_with_offset(&mut self, text: &str) -> Result<FieldMask, DecodeError> {
        let (day, offset) = int_prefix(text).map_err(|_| DecodeError::FieldOutOfRange)?;
        if day < 0 {
            return Err(DecodeError::FieldOutOfRange);
        }
        self.set_julian_day(i64::from(day));
        self.offset_east = offset_seconds_east(offset)?;
        self.prefix = None;
        Ok(FieldMask::DATE | FieldMask::TIME | FieldMask::ZONE)
    }

    fn set_julian_day(&mut self, julian_day: i64) {
        let date = calendar::date_from_julian_day(julian_day);
        self.tm.year = date.year;
        self.tm.month = date.month;
        self.tm.day = date.day;
        self.year_style = YearStyle::Astronomical;
    }

    fn time_field(&mut self, text: &str) -> Result<FieldMask, DecodeError> {
        self.take_time_prefix()?;
        let time = clock::parse_clock_time(text)?;
        if time.exceeds_one_day() {
            return Err(DecodeError::FieldOutOfRange);
        }
        self.tm.time = time;
        Ok(FieldMask::TIME)
    }

    fn take_time_prefix(&mut self) -> Result<(), DecodeError> {
        match self.prefix.take() {
            None | Some(Prefix::Time) => Ok(()),
            Some(Prefix::Julian | Prefix::OtherUnit) => Err(DecodeError::Malformed),
        }
    }

    fn offset_field(&mut self, text: &str) -> Result<FieldMask, DecodeError> {
        self.offset_east = offset_seconds_east(text)?;
        Ok(FieldMask::ZONE)
    }

    fn finish(mut self) -> Result<Decoded, DecodeError> {
        if self.prefix.is_some() {
            return Err(DecodeError::Malformed);
        }
        if let Some(special) = self.special {
            return Ok(Decoded::Special(special));
        }
        self.validate_date()?;
        self.apply_meridiem()?;
        if !self.seen.contains(FieldMask::DATE) {
            return Err(DecodeError::Malformed);
        }
        let zone = self.input_zone()?;
        if self.reads_clock {
            return Err(DecodeError::ReadsClock);
        }
        Ok(Decoded::Civil(CivilInput {
            date: YearMonthDay { year: self.tm.year, month: self.tm.month, day: self.tm.day },
            time: self.tm.time,
            zone,
        }))
    }

    fn validate_date(&mut self) -> Result<(), DecodeError> {
        if self.seen.contains(FieldMask::YEAR) {
            self.tm.year = self.calendar_year()?;
        }
        if self.seen.contains(FieldMask::DAY_OF_YEAR) {
            let january_first = YearMonthDay { year: self.tm.year, month: 1, day: 1 };
            self.set_julian_day(calendar::julian_day(january_first) + self.tm.day_of_year - 1);
        }
        let bad_month = self.seen.contains(FieldMask::MONTH) && !(1..=12).contains(&self.tm.month);
        let bad_day = self.seen.contains(FieldMask::DAY) && !(1..=31).contains(&self.tm.day);
        let past_month_end = self.seen.contains(FieldMask::DATE)
            && calendar::days_in_month(self.tm.year, self.tm.month)
                .is_none_or(|last_day| self.tm.day > last_day);
        if bad_month || bad_day || past_month_end {
            return Err(DecodeError::FieldOutOfRange);
        }
        Ok(())
    }

    // AD/BC years have no year zero: 1 BC is astronomical year 0. One- and two-digit years
    // map to 1970..=2069, and Julian day input already carries an astronomical year.
    fn calendar_year(&self) -> Result<i64, DecodeError> {
        let year = self.tm.year;
        match (self.year_style, self.era) {
            (YearStyle::Astronomical, Era::Ad | Era::Bc) => Ok(year),
            (YearStyle::Written | YearStyle::TwoDigit, Era::Bc) if year > 0 => Ok(1 - year),
            (YearStyle::Written, Era::Ad) if year > 0 => Ok(year),
            (YearStyle::TwoDigit, Era::Ad) if year >= 0 => Ok(expand_two_digit_year(year)),
            (YearStyle::Written | YearStyle::TwoDigit, Era::Ad | Era::Bc) => {
                Err(DecodeError::FieldOutOfRange)
            }
        }
    }

    // 12 AM is midnight and 12 PM is noon; an hour above 12 cannot carry AM or PM.
    fn apply_meridiem(&mut self) -> Result<(), DecodeError> {
        let Some(meridiem) = self.meridiem else { return Ok(()) };
        let hour = self.tm.time.hour;
        if hour > 12 {
            return Err(DecodeError::FieldOutOfRange);
        }
        self.tm.time.hour = match (meridiem, hour == 12) {
            (Meridiem::Am, true) => 0,
            (Meridiem::Pm, false) => hour + 12,
            (Meridiem::Am, false) | (Meridiem::Pm, true) => hour,
        };
        Ok(())
    }

    // A DST modifier only adjusts a fixed zone given in the same literal.
    fn input_zone(&mut self) -> Result<InputZone, DecodeError> {
        let modified = self.seen.contains(FieldMask::DST_MODIFIER);
        match self.zone_name.take() {
            Some(_) if modified => Err(DecodeError::Malformed),
            Some(ZoneName::Named(zone)) => Ok(InputZone::Named { zone }),
            Some(ZoneName::Abbreviated { abbreviation, zone }) => {
                Ok(InputZone::Abbreviated { abbreviation, zone })
            }
            None if self.seen.contains(FieldMask::ZONE) => {
                Ok(InputZone::Fixed { seconds_east: self.offset_east })
            }
            None if modified => Err(DecodeError::Malformed),
            None => Ok(InputZone::Session),
        }
    }
}
