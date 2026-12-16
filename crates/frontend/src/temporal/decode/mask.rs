use std::ops::BitOr;

use super::DecodeError;

/// The set of date/time components a literal has supplied so far; supplying one twice is a
/// syntax error.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct FieldMask(u16);

impl FieldMask {
    pub(super) const NONE: Self = Self(0);
    pub(super) const YEAR: Self = Self(1);
    pub(super) const MONTH: Self = Self(1 << 1);
    pub(super) const DAY: Self = Self(1 << 2);
    pub(super) const DAY_OF_YEAR: Self = Self(1 << 3);
    pub(super) const TIME: Self = Self(1 << 4);
    pub(super) const ZONE: Self = Self(1 << 5);
    pub(super) const DAYLIGHT_ZONE: Self = Self(1 << 6);
    pub(super) const DYNAMIC_ZONE: Self = Self(1 << 7);
    pub(super) const DST_MODIFIER: Self = Self(1 << 8);
    pub(super) const MERIDIEM: Self = Self(1 << 9);
    pub(super) const WEEKDAY: Self = Self(1 << 10);
    pub(super) const ERA: Self = Self(1 << 11);
    pub(super) const YEAR_MONTH: Self = Self(Self::YEAR.0 | Self::MONTH.0);
    pub(super) const MONTH_DAY: Self = Self(Self::MONTH.0 | Self::DAY.0);
    pub(super) const DATE: Self = Self(Self::YEAR.0 | Self::MONTH.0 | Self::DAY.0);

    pub(super) fn claim(&mut self, other: Self) -> Result<(), DecodeError> {
        if self.intersects(other) {
            return Err(DecodeError::Malformed);
        }
        *self = *self | other;
        Ok(())
    }

    pub(super) const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub(super) const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub(super) const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub(super) const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

impl BitOr for FieldMask {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}
