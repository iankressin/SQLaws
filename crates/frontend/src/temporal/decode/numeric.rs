use super::clock::TimeOfDay;
use super::mask::FieldMask;
use super::{DecodeError, Decoder, Prefix, YearStyle};
use crate::temporal::DateOrder;
use crate::temporal::keywords::{self, Keyword};
use crate::temporal::numbers::{fraction_micros, fraction_value, int_prefix, wrapping_atoi};

const MAX_DATE_PARTS: usize = 25;

/// Splits a date field such as `2026-11-01` or `1-nov-2026` into runs of digits or letters.
/// Each run swallows the one character that follows it, and parts beyond the 25th are ignored.
fn split_date_parts(text: &str) -> Result<Vec<&str>, DecodeError> {
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() && parts.len() < MAX_DATE_PARTS {
        let start = rest.trim_start_matches(|character: char| !character.is_ascii_alphanumeric());
        let numeric = start.starts_with(|character: char| character.is_ascii_digit());
        let run_length = start
            .find(|character: char| {
                if numeric { !character.is_ascii_digit() } else { !character.is_ascii_alphabetic() }
            })
            .unwrap_or(start.len());
        let Some((part, after)) =
            start.split_at_checked(run_length).filter(|(part, _)| !part.is_empty())
        else {
            return Err(DecodeError::Malformed);
        };
        parts.push(part);
        let mut following = after.chars();
        following.next();
        rest = following.as_str();
    }
    Ok(parts)
}

fn is_word(part: &str) -> bool {
    part.starts_with(|character: char| character.is_ascii_alphabetic())
}

impl Decoder {
    pub(super) fn number_field(&mut self, text: &str) -> Result<FieldMask, DecodeError> {
        if let Some(prefix) = self.prefix {
            return self.prefixed_number(prefix, text);
        }
        let point = text.find('.');
        let has_date = self.seen.intersects(FieldMask::DATE);
        if point.is_some() && !has_date {
            return self.date_string(text, self.seen);
        }
        let run_together = text.len() >= 6 && (!has_date || !self.seen.intersects(FieldMask::TIME));
        if point.is_some_and(|index| index > 2) || run_together {
            return self.concatenated(text, self.seen);
        }
        self.date_number(text, self.text_month, self.seen)
    }

    fn prefixed_number(&mut self, prefix: Prefix, text: &str) -> Result<FieldMask, DecodeError> {
        let (value, rest) = int_prefix(text).map_err(|_| DecodeError::FieldOutOfRange)?;
        if !rest.is_empty() && !rest.starts_with('.') {
            return Err(DecodeError::Malformed);
        }
        let claimed = match prefix {
            Prefix::Julian => self.julian_number(value, rest)?,
            Prefix::Time => self.concatenated(text, self.seen | FieldMask::DATE)?,
            Prefix::OtherUnit => return Err(DecodeError::Malformed),
        };
        self.prefix = None;
        self.special = None;
        Ok(claimed)
    }

    fn julian_number(&mut self, day: i32, fraction: &str) -> Result<FieldMask, DecodeError> {
        if day < 0 {
            return Err(DecodeError::FieldOutOfRange);
        }
        self.set_julian_day(i64::from(day));
        if fraction.is_empty() {
            return Ok(FieldMask::DATE);
        }
        let day_fraction = fraction_value(fraction).ok_or(DecodeError::Malformed)?;
        self.time = TimeOfDay::from_day_fraction(day_fraction).ok_or(DecodeError::Malformed)?;
        Ok(FieldMask::DATE | FieldMask::TIME)
    }

    /// Reads a field with separators (`2026-11-01`, `11/01/2026`, `1-nov-2026`, `2026.305`):
    /// a month name first, then the other parts in the context the name and `seen` give them.
    /// Filler words are not dropped here, so they fail as numbers.
    pub(super) fn date_string(
        &mut self,
        text: &str,
        seen: FieldMask,
    ) -> Result<FieldMask, DecodeError> {
        let mut known = seen;
        let mut text_month = false;
        let mut numbers = Vec::new();
        for part in split_date_parts(text)? {
            if !is_word(part) {
                numbers.push(part);
                continue;
            }
            match keywords::lookup(part) {
                Some(Keyword::Filler) => numbers.push(part),
                Some(Keyword::Month(month)) => {
                    self.date.month = i64::from(month);
                    text_month = true;
                    known.claim(FieldMask::MONTH)?;
                }
                Some(
                    Keyword::Special(_)
                    | Keyword::Now
                    | Keyword::Today
                    | Keyword::Tomorrow
                    | Keyword::Yesterday
                    | Keyword::Midnight
                    | Keyword::Weekday
                    | Keyword::Meridiem(_)
                    | Keyword::Era(_)
                    | Keyword::DaylightSaving
                    | Keyword::Prefix(_),
                )
                | None => return Err(DecodeError::Malformed),
            }
        }
        for number in numbers {
            let claimed = self.date_number(number, text_month, known)?;
            known.claim(claimed)?;
        }
        if known.difference(FieldMask::DAY_OF_YEAR | FieldMask::ZONE) != FieldMask::DATE {
            return Err(DecodeError::Malformed);
        }
        Ok(known.difference(seen))
    }

    /// Reads one number of a date, deciding from what is already known (and `DateStyle`)
    /// whether it is the year, month or day.
    pub(super) fn date_number(
        &mut self,
        text: &str,
        text_month: bool,
        seen: FieldMask,
    ) -> Result<FieldMask, DecodeError> {
        let (value, rest) = int_prefix(text).map_err(|_| DecodeError::FieldOutOfRange)?;
        if rest.len() == text.len() {
            return Err(DecodeError::Malformed);
        }
        if rest.starts_with('.') {
            if text.len() - rest.len() > 2 {
                return self.concatenated(text, seen | FieldMask::DATE);
            }
            self.time.micros = fraction_micros(rest).ok_or(DecodeError::Malformed)?;
        } else if !rest.is_empty() {
            return Err(DecodeError::Malformed);
        }
        let value = i64::from(value);
        let is_day_of_year = text.len() == 3
            && seen.intersection(FieldMask::DATE) == FieldMask::YEAR
            && (1..=366).contains(&value);
        if is_day_of_year {
            self.day_of_year = value;
            return Ok(FieldMask::DAY_OF_YEAR | FieldMask::MONTH | FieldMask::DAY);
        }
        let claimed = self.place_date_number(value, text, text_month, seen)?;
        if claimed == FieldMask::YEAR {
            self.year_style =
                if text.len() <= 2 { YearStyle::TwoDigit } else { YearStyle::Written };
        }
        Ok(claimed)
    }

    fn place_date_number(
        &mut self,
        value: i64,
        text: &str,
        text_month: bool,
        seen: FieldMask,
    ) -> Result<FieldMask, DecodeError> {
        let long = text.len() >= 3;
        match seen.intersection(FieldMask::DATE) {
            FieldMask::NONE => Ok(self.first_date_number(value, long)),
            FieldMask::YEAR | FieldMask::DAY => Ok(self.set_month(value)),
            FieldMask::MONTH if text_month && (long || self.order == DateOrder::Ymd) => {
                Ok(self.set_year(value))
            }
            FieldMask::YEAR_MONTH
                if text_month && long && self.year_style == YearStyle::TwoDigit =>
            {
                self.year_style = YearStyle::Written;
                self.date.day = self.date.year;
                self.date.year = value;
                Ok(FieldMask::DAY)
            }
            FieldMask::MONTH | FieldMask::YEAR_MONTH => Ok(self.set_day(value)),
            FieldMask::MONTH_DAY => Ok(self.set_year(value)),
            FieldMask::DATE => self.concatenated(text, seen),
            _ => Err(DecodeError::Malformed),
        }
    }

    fn first_date_number(&mut self, value: i64, long: bool) -> FieldMask {
        match (long, self.order) {
            (true, DateOrder::Mdy | DateOrder::Dmy | DateOrder::Ymd) | (false, DateOrder::Ymd) => {
                self.set_year(value)
            }
            (false, DateOrder::Dmy) => self.set_day(value),
            (false, DateOrder::Mdy) => self.set_month(value),
        }
    }

    fn set_year(&mut self, value: i64) -> FieldMask {
        self.date.year = value;
        FieldMask::YEAR
    }

    fn set_month(&mut self, value: i64) -> FieldMask {
        self.date.month = value;
        FieldMask::MONTH
    }

    fn set_day(&mut self, value: i64) -> FieldMask {
        self.date.day = value;
        FieldMask::DAY
    }

    /// Reads run-together digits: `yyyymmdd` (or `yymmdd`, any year width) while the date is
    /// incomplete, otherwise `hhmmss` or `hhmm`, each optionally followed by a fraction.
    pub(super) fn concatenated(
        &mut self,
        text: &str,
        seen: FieldMask,
    ) -> Result<FieldMask, DecodeError> {
        if let Some((digits, fraction)) =
            text.find('.').and_then(|point| text.split_at_checked(point))
        {
            self.time.micros = fraction_micros(fraction).ok_or(DecodeError::Malformed)?;
            return self.concatenated_time(digits, seen);
        }
        if !seen.contains(FieldMask::DATE) && text.len() >= 6 {
            return self.concatenated_date(text);
        }
        self.concatenated_time(text, seen)
    }

    fn concatenated_date(&mut self, digits: &str) -> Result<FieldMask, DecodeError> {
        let length = digits.len();
        let (year_and_month, day) =
            digits.split_at_checked(length - 2).ok_or(DecodeError::Malformed)?;
        let (year, month) =
            year_and_month.split_at_checked(length - 4).ok_or(DecodeError::Malformed)?;
        self.date.day = wrapping_atoi(day);
        self.date.month = wrapping_atoi(month);
        self.date.year = wrapping_atoi(year);
        if year.len() == 2 {
            self.year_style = YearStyle::TwoDigit;
        }
        Ok(FieldMask::DATE)
    }

    fn concatenated_time(
        &mut self,
        digits: &str,
        seen: FieldMask,
    ) -> Result<FieldMask, DecodeError> {
        if seen.contains(FieldMask::TIME) {
            return Err(DecodeError::Malformed);
        }
        let (hour_and_minute, second) = match digits.len() {
            6 => digits.split_at_checked(4).ok_or(DecodeError::Malformed)?,
            4 => (digits, ""),
            _ => return Err(DecodeError::Malformed),
        };
        let (hour, minute) = hour_and_minute.split_at_checked(2).ok_or(DecodeError::Malformed)?;
        self.time.hour = wrapping_atoi(hour);
        self.time.minute = wrapping_atoi(minute);
        self.time.second = wrapping_atoi(second);
        Ok(FieldMask::TIME)
    }
}
