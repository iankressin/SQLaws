use super::clock::TimeOfDay;
use super::mask::FieldMask;
use super::{DecodeError, Decoder, Prefix, SpecialValue, ZoneName};
use crate::temporal::keywords::{self, Keyword, Reserved, Unit};
use crate::temporal::rules::ZoneRules;
use crate::temporal::zones::{self, ZoneAbbreviation};

const DST_SHIFT_SECONDS: i32 = 3_600;

impl Decoder {
    /// Reads a word; zone abbreviations take precedence over the built-in keywords. Filler
    /// words claim nothing.
    pub(super) fn word_field(&mut self, word: &str) -> Result<FieldMask, DecodeError> {
        if let Some(abbreviation) = zones::abbreviation(word) {
            return self.zone_abbreviation(word, abbreviation);
        }
        if let Some(keyword) = keywords::lookup(word) {
            return self.keyword(keyword);
        }
        let zone = ZoneRules::named(word).ok_or(DecodeError::Malformed)?;
        self.zone_name = Some(ZoneName::Named(zone));
        Ok(FieldMask::ZONE)
    }

    fn zone_abbreviation(
        &mut self,
        word: &str,
        abbreviation: ZoneAbbreviation,
    ) -> Result<FieldMask, DecodeError> {
        match abbreviation {
            ZoneAbbreviation::Standard(seconds_east) => {
                self.offset_east = seconds_east;
                Ok(FieldMask::ZONE)
            }
            ZoneAbbreviation::Daylight(seconds_east) => {
                self.offset_east = seconds_east;
                Ok(FieldMask::DAYLIGHT_ZONE | FieldMask::ZONE)
            }
            ZoneAbbreviation::Dynamic(name) => {
                let zone = ZoneRules::named(name)
                    .ok_or_else(|| DecodeError::UnknownTimeZone { name: name.to_owned() })?;
                let abbreviation = word.to_owned();
                self.zone_name = Some(ZoneName::Abbreviated { abbreviation, zone });
                Ok(FieldMask::DYNAMIC_ZONE | FieldMask::ZONE)
            }
        }
    }

    fn keyword(&mut self, keyword: Keyword) -> Result<FieldMask, DecodeError> {
        Ok(match keyword {
            Keyword::Filler => FieldMask::NONE,
            Keyword::Reserved(reserved) => self.reserved(reserved),
            Keyword::Month(month) => self.month_name(month),
            Keyword::DaylightSaving => {
                self.offset_east += DST_SHIFT_SECONDS;
                FieldMask::DST_MODIFIER | FieldMask::DAYLIGHT_ZONE
            }
            Keyword::Meridiem(meridiem) => {
                self.meridiem = Some(meridiem);
                FieldMask::MERIDIEM
            }
            Keyword::Era(era) => {
                self.era = era;
                FieldMask::ERA
            }
            Keyword::Weekday => FieldMask::WEEKDAY,
            Keyword::Unit(Unit::Julian) => self.start_prefix(Prefix::Julian)?,
            Keyword::Unit(Unit::Other) => self.start_prefix(Prefix::OtherUnit)?,
            Keyword::TimeMarker if self.seen.contains(FieldMask::DATE) => {
                self.start_prefix(Prefix::Time)?
            }
            Keyword::TimeMarker => return Err(DecodeError::Malformed),
        })
    }

    fn start_prefix(&mut self, prefix: Prefix) -> Result<FieldMask, DecodeError> {
        if self.prefix.is_some() {
            return Err(DecodeError::Malformed);
        }
        self.prefix = Some(prefix);
        Ok(FieldMask::NONE)
    }

    fn reserved(&mut self, reserved: Reserved) -> FieldMask {
        let everything = FieldMask::DATE | FieldMask::TIME | FieldMask::ZONE;
        match reserved {
            Reserved::Epoch => self.special_value(SpecialValue::Epoch),
            Reserved::Infinity => self.special_value(SpecialValue::Infinity),
            Reserved::NegativeInfinity => self.special_value(SpecialValue::NegativeInfinity),
            Reserved::Now => {
                self.read_clock();
                everything
            }
            Reserved::Today | Reserved::Tomorrow | Reserved::Yesterday => {
                self.read_clock();
                FieldMask::DATE
            }
            Reserved::Midnight => {
                self.special = None;
                self.tm.time = TimeOfDay { micros: self.tm.time.micros, ..TimeOfDay::default() };
                self.offset_east = 0;
                FieldMask::TIME | FieldMask::ZONE
            }
        }
    }

    fn special_value(&mut self, value: SpecialValue) -> FieldMask {
        self.special = Some(value);
        FieldMask::DATE | FieldMask::TIME | FieldMask::ZONE
    }

    fn read_clock(&mut self) {
        self.special = None;
        self.reads_clock = true;
        self.tm.year = 2000;
        self.tm.month = 1;
        self.tm.day = 1;
    }

    // A month name after a lone number makes that number the day: `1 Nov 2026`.
    fn month_name(&mut self, month: u8) -> FieldMask {
        let number_was_day = self.seen.contains(FieldMask::MONTH)
            && !self.text_month
            && !self.seen.contains(FieldMask::DAY)
            && (1..=31).contains(&self.tm.month);
        let claimed = if number_was_day {
            self.tm.day = self.tm.month;
            FieldMask::DAY
        } else {
            FieldMask::MONTH
        };
        self.text_month = true;
        self.tm.month = i64::from(month);
        claimed
    }
}
