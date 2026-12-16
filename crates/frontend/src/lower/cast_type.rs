use std::fmt;

use sqlparser::ast::{CharacterLength, DataType, ExactNumberInfo, TimezoneInfo};
use sqlws_ir::{NumericTypmod, SqlType};

use super::temporal::{TemporalType, rounding_precision};
use crate::numeric::NumericError;

const MAX_VARCHAR_LENGTH: u64 = 10_485_760;

/// A type named by a cast. Unlike [`SqlType`] it keeps the integer width, which decides whether
/// `PostgreSQL` can cast a `boolean` to it. `VARCHAR` is [`CastType::Text`]; `DECIMAL` and `DEC`
/// are [`CastType::Numeric`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CastType {
    SmallInt,
    Int,
    BigInt,
    Bool,
    Text,
    Date,
    Timestamp,
    TimestampTz,
    Numeric,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ExplicitCast {
    Exists,
    Missing,
    DependsOnIntegerWidth,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct CastTarget {
    pub(super) ty: CastType,
    pub(super) rounding: Option<u8>,
    pub(super) typmod: Option<NumericTypmod>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct TemporalTarget {
    pub(super) ty: TemporalType,
    pub(super) rounding: Option<u8>,
}

impl CastType {
    #[must_use]
    pub const fn sql_type(self) -> SqlType {
        match self {
            Self::SmallInt | Self::Int | Self::BigInt => SqlType::Int,
            Self::Bool => SqlType::Bool,
            Self::Text => SqlType::Text,
            Self::Date => SqlType::Date,
            Self::Timestamp => SqlType::Timestamp,
            Self::TimestampTz => SqlType::TimestampTz,
            Self::Numeric => SqlType::Numeric,
        }
    }

    // PostgreSQL's pg_cast among the modeled types: text converts to and from every type through
    // the I/O functions, integers and numeric convert among themselves, date/timestamp/timestamptz
    // convert among themselves, and boolean converts only to and from the 4-byte integer.
    pub(super) const fn explicit_cast_from(self, source: SqlType) -> ExplicitCast {
        match source {
            SqlType::Text => ExplicitCast::Exists,
            SqlType::Int => self.cast_from_number(ExplicitCast::DependsOnIntegerWidth),
            SqlType::Bool => self.cast_from_boolean(),
            SqlType::Date | SqlType::Timestamp | SqlType::TimestampTz => self.cast_from_temporal(),
            SqlType::Numeric => self.cast_from_number(ExplicitCast::Missing),
            SqlType::Opaque => ExplicitCast::Missing,
        }
    }

    const fn cast_from_number(self, to_boolean: ExplicitCast) -> ExplicitCast {
        match self {
            Self::SmallInt | Self::Int | Self::BigInt | Self::Text | Self::Numeric => {
                ExplicitCast::Exists
            }
            Self::Bool => to_boolean,
            Self::Date | Self::Timestamp | Self::TimestampTz => ExplicitCast::Missing,
        }
    }

    const fn cast_from_boolean(self) -> ExplicitCast {
        match self {
            Self::Int | Self::Bool | Self::Text => ExplicitCast::Exists,
            Self::SmallInt
            | Self::BigInt
            | Self::Date
            | Self::Timestamp
            | Self::TimestampTz
            | Self::Numeric => ExplicitCast::Missing,
        }
    }

    const fn cast_from_temporal(self) -> ExplicitCast {
        match self {
            Self::Text | Self::Date | Self::Timestamp | Self::TimestampTz => ExplicitCast::Exists,
            Self::SmallInt | Self::Int | Self::BigInt | Self::Bool | Self::Numeric => {
                ExplicitCast::Missing
            }
        }
    }
}

impl fmt::Display for CastType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SmallInt => f.write_str("SMALLINT"),
            Self::BigInt => f.write_str("BIGINT"),
            Self::Int
            | Self::Bool
            | Self::Text
            | Self::Date
            | Self::Timestamp
            | Self::TimestampTz
            | Self::Numeric => self.sql_type().fmt(f),
        }
    }
}

impl CastTarget {
    /// The cast target named by `data_type`, or `None` if sqlws does not model that type.
    ///
    /// # Errors
    /// Returns [`NumericError::InvalidTypmod`] if a `numeric(p, s)` precision or scale is out of
    /// range, which `PostgreSQL` reports before looking at the cast operand.
    pub(super) fn from_data_type(data_type: &DataType) -> Result<Option<Self>, NumericError> {
        let plain = |ty| Ok(Some(Self { ty, rounding: None, typmod: None }));
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        match data_type {
            DataType::SmallInt(None) | DataType::Int2(None) => plain(CastType::SmallInt),
            DataType::Int(None) | DataType::Integer(None) | DataType::Int4(None) => {
                plain(CastType::Int)
            }
            DataType::BigInt(None) | DataType::Int8(None) => plain(CastType::BigInt),
            DataType::Bool | DataType::Boolean => plain(CastType::Bool),
            DataType::Text => plain(CastType::Text),
            DataType::Varchar(length) | DataType::CharacterVarying(length)
                if is_valid_varchar_length(length.as_ref()) =>
            {
                plain(CastType::Text)
            }
            DataType::Date => plain(CastType::Date),
            DataType::Timestamp(precision, time_zone) => Ok(Some(Self {
                ty: timestamp_type(*time_zone),
                rounding: rounding_precision(*precision),
                typmod: None,
            })),
            DataType::Numeric(info) | DataType::Decimal(info) | DataType::Dec(info) => {
                let typmod = numeric_typmod(info)?;
                Ok(Some(Self { ty: CastType::Numeric, rounding: None, typmod }))
            }
            _ => Ok(None),
        }
    }

    /// Whether casting a column that already has this target's type leaves every value unchanged.
    pub(super) const fn is_identity_on_own_type(self) -> bool {
        match self.ty {
            CastType::Date | CastType::Timestamp | CastType::TimestampTz => self.rounding.is_none(),
            CastType::Numeric => self.typmod.is_none(),
            CastType::SmallInt
            | CastType::Int
            | CastType::BigInt
            | CastType::Bool
            | CastType::Text => false,
        }
    }

    pub(super) fn temporal(self) -> Option<TemporalTarget> {
        let ty = TemporalType::from_sql_type(self.ty.sql_type())?;
        Some(TemporalTarget { ty, rounding: self.rounding })
    }
}

// PostgreSQL accepts varchar lengths from 1 to 10485760 characters and has no length units.
const fn is_valid_varchar_length(length: Option<&CharacterLength>) -> bool {
    match length {
        None => true,
        Some(CharacterLength::IntegerLength { length, unit: None }) => {
            *length >= 1 && *length <= MAX_VARCHAR_LENGTH
        }
        Some(CharacterLength::IntegerLength { unit: Some(_), .. } | CharacterLength::Max) => false,
    }
}

// PostgreSQL reads numeric(p) as numeric(p,0).
fn numeric_typmod(info: &ExactNumberInfo) -> Result<Option<NumericTypmod>, NumericError> {
    let (precision, scale) = match *info {
        ExactNumberInfo::None => return Ok(None),
        ExactNumberInfo::Precision(precision) => (precision, 0),
        ExactNumberInfo::PrecisionAndScale(precision, scale) => (precision, scale),
    };
    Ok(Some(NumericTypmod::from_raw(precision, scale)?))
}

const fn timestamp_type(time_zone: TimezoneInfo) -> CastType {
    match time_zone {
        TimezoneInfo::None | TimezoneInfo::WithoutTimeZone => CastType::Timestamp,
        TimezoneInfo::WithTimeZone | TimezoneInfo::Tz => CastType::TimestampTz,
    }
}
