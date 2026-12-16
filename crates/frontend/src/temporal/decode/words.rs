use super::clock::TimeOfDay;
use super::mask::FieldMask;
use super::{DecodeError, Decoder, InputZone, YearMonthDay};
use crate::temporal::keywords::{self, Keyword, Prefix};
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
        self.zone_name = Some(InputZone::Named { zone });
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
                self.zone_name = Some(InputZone::Abbreviated { abbreviation, zone });
                Ok(FieldMask::DYNAMIC_ZONE | FieldMask::ZONE)
            }
        }
    }

    fn keyword(&mut self, keyword: Keyword) -> Result<FieldMask, DecodeError> {
        Ok(match keyword {
            Keyword::Filler => FieldMask::NONE,
            Keyword::Special(value) => {
                self.special = Some(value);
                FieldMask::DATE | FieldMask::TIME | FieldMask::ZONE
            }
            Keyword::Now => self.read_clock() | FieldMask::TIME | FieldMask::ZONE,
            Keyword::Today | Keyword::Tomorrow | Keyword::Yesterday => self.read_clock(),
            Keyword::Midnight => {
                self.special = None;
                self.time = TimeOfDay { micros: self.time.micros, ..TimeOfDay::default() };
                self.offset_east = 0;
                FieldMask::TIME | FieldMask::ZONE
            }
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
            Keyword::Prefix(Prefix::Time) if !self.seen.contains(FieldMask::DATE) => {
                return Err(DecodeError::Malformed);
            }
            Keyword::Prefix(_) if self.prefix.is_some() => return Err(DecodeError::Malformed),
            Keyword::Prefix(prefix) => {
                self.prefix = Some(prefix);
                FieldMask::NONE
            }
        })
    }

    fn read_clock(&mut self) -> FieldMask {
        self.special = None;
        self.reads_clock = true;
        self.date = YearMonthDay { year: 2000, month: 1, day: 1 };
        FieldMask::DATE
    }

    // A month name after a lone number makes that number the day: `1 Nov 2026`.
    fn month_name(&mut self, month: u8) -> FieldMask {
        let number_was_day = self.seen.contains(FieldMask::MONTH)
            && !self.text_month
            && !self.seen.contains(FieldMask::DAY)
            && (1..=31).contains(&self.date.month);
        let claimed = if number_was_day {
            self.date.day = self.date.month;
            FieldMask::DAY
        } else {
            FieldMask::MONTH
        };
        self.text_month = true;
        self.date.month = i64::from(month);
        claimed
    }
}
