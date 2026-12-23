use sqlws_ir::Timestamp;

/// The values the solver may choose for symbolic input cells.
///
/// [`InputDomain::POSTGRES`], the default, is every value a `PostgreSQL` column of each type can
/// store, so a proof covers every database `PostgreSQL` accepts. A narrowed domain restricts the
/// finite range of `timestamp` and `timestamptz` input cells (`NULL`, `-infinity` and `infinity`
/// stay allowed), the values of `numeric` input cells ([`NumericDomain`]), or the integer range. Every other
/// type keeps its full domain. A law proven in a narrowed domain is proven only for databases
/// whose values lie inside it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputDomain {
    finite_timestamp_min: Timestamp,
    finite_timestamp_max: Timestamp,
    numeric_domain: NumericDomain,
    integer_range: Option<(i64, i64)>,
}

/// The values the solver may choose for `numeric` input cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NumericDomain {
    /// Every value `PostgreSQL` stores: `NaN` in every column, `-Infinity` and `Infinity` in
    /// unconstrained `numeric` columns, and every finite value a `numeric(p,s)` typmod admits.
    Postgres,
    /// Finite decimals only, as `DECIMAL` engines without `NaN` or infinities store them. A
    /// `numeric(p,s)` cell holds at most `min(p, max_precision)` significant digits at scale `s`,
    /// and an unconstrained `numeric` cell holds at most `max_precision` digits at scale
    /// `unconstrained_scale`.
    BoundedDecimal { max_precision: u16, unconstrained_scale: u16 },
}

impl NumericDomain {
    /// The most fractional digits an unconstrained `numeric` cell holds, if the domain limits them.
    pub(crate) const fn unconstrained_scale(self) -> Option<u16> {
        if let Self::BoundedDecimal { unconstrained_scale, .. } = self {
            Some(unconstrained_scale)
        } else {
            None
        }
    }
}

/// The largest precision [`InputDomain::with_bounded_numeric`] accepts, the widest `DECIMAL`
/// common engines support.
pub const MAX_BOUNDED_NUMERIC_PRECISION: u16 = 38;

/// How far a second solve restricts unconstrained `numeric` input cells after a model gave one
/// a value `PostgreSQL` cannot store. Each level includes the restrictions of the levels below.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum DecimalRefinement {
    /// At most 16383 fractional digits, `PostgreSQL`'s largest `numeric` scale.
    Scale,
    /// Additionally fewer than 131072 integer digits, `PostgreSQL`'s largest `numeric` magnitude.
    ScaleAndMagnitude,
}

/// Why [`InputDomain::with_finite_timestamp_range`] rejected a range.
#[derive(Debug, Clone, Copy, Eq, PartialEq, thiserror::Error)]
pub enum InputDomainError {
    #[error("integer range is empty: its minimum {min} is after its maximum {max}")]
    EmptyIntegerRange { min: i64, max: i64 },

    #[error(
        "timestamp range bound {bound} must be finite; -infinity and infinity stay allowed in every input domain"
    )]
    InfiniteTimestampBound { bound: Timestamp },

    #[error("timestamp range is empty: its minimum {min} is after its maximum {max}")]
    EmptyTimestampRange { min: Timestamp, max: Timestamp },

    #[error(
        "bounded numeric precision {max_precision} must be between 1 and {MAX_BOUNDED_NUMERIC_PRECISION}"
    )]
    NumericPrecisionOutOfRange { max_precision: u16 },

    #[error("bounded numeric scale {unconstrained_scale} exceeds its precision {max_precision}")]
    NumericScaleExceedsPrecision { max_precision: u16, unconstrained_scale: u16 },
}

impl InputDomain {
    /// `PostgreSQL`'s full domain: finite `timestamp` and `timestamptz` cells range over
    /// [`Timestamp::MIN`]`..=`[`Timestamp::MAX`] and `numeric` cells over
    /// [`NumericDomain::Postgres`].
    pub const POSTGRES: Self = Self {
        finite_timestamp_min: Timestamp::MIN,
        finite_timestamp_max: Timestamp::MAX,
        numeric_domain: NumericDomain::Postgres,
        integer_range: None,
    };

    /// Restricts finite `timestamp` and `timestamptz` input cells to `min..=max`.
    ///
    /// Every finite [`Timestamp`] lies inside `PostgreSQL`'s finite range, so the narrowed range
    /// always does too.
    ///
    /// # Errors
    /// Returns [`InputDomainError::InfiniteTimestampBound`] if `min` or `max` is `-infinity` or
    /// `infinity`, and [`InputDomainError::EmptyTimestampRange`] if `min` is after `max`.
    pub fn with_finite_timestamp_range(
        min: Timestamp,
        max: Timestamp,
    ) -> Result<Self, InputDomainError> {
        if let Some(bound) = [min, max].into_iter().find(|bound| !bound.is_finite()) {
            return Err(InputDomainError::InfiniteTimestampBound { bound });
        }
        if min > max {
            return Err(InputDomainError::EmptyTimestampRange { min, max });
        }
        Ok(Self { finite_timestamp_min: min, finite_timestamp_max: max, ..Self::POSTGRES })
    }

    /// Restricts integer inputs without limiting intermediate results.
    ///
    /// # Errors
    /// Returns [`InputDomainError::EmptyIntegerRange`] when `min > max`.
    pub const fn with_integer_range(self, min: i64, max: i64) -> Result<Self, InputDomainError> {
        if min > max {
            return Err(InputDomainError::EmptyIntegerRange { min, max });
        }
        Ok(Self { integer_range: Some((min, max)), ..self })
    }

    #[must_use]
    pub const fn integer_range(self) -> Option<(i64, i64)> {
        self.integer_range
    }

    /// Restricts `numeric` input cells to [`NumericDomain::BoundedDecimal`], keeping the
    /// timestamp range of `self`.
    ///
    /// # Errors
    /// Returns [`InputDomainError::NumericPrecisionOutOfRange`] if `max_precision` is outside
    /// `1..=`[`MAX_BOUNDED_NUMERIC_PRECISION`], and
    /// [`InputDomainError::NumericScaleExceedsPrecision`] if `unconstrained_scale` exceeds
    /// `max_precision`.
    pub const fn with_bounded_numeric(
        self,
        max_precision: u16,
        unconstrained_scale: u16,
    ) -> Result<Self, InputDomainError> {
        if max_precision == 0 || max_precision > MAX_BOUNDED_NUMERIC_PRECISION {
            return Err(InputDomainError::NumericPrecisionOutOfRange { max_precision });
        }
        if unconstrained_scale > max_precision {
            return Err(InputDomainError::NumericScaleExceedsPrecision {
                max_precision,
                unconstrained_scale,
            });
        }
        let numeric_domain = NumericDomain::BoundedDecimal { max_precision, unconstrained_scale };
        Ok(Self { numeric_domain, ..self })
    }

    #[must_use]
    pub const fn finite_timestamp_min(self) -> Timestamp {
        self.finite_timestamp_min
    }

    #[must_use]
    pub const fn finite_timestamp_max(self) -> Timestamp {
        self.finite_timestamp_max
    }

    #[must_use]
    pub const fn numeric_domain(self) -> NumericDomain {
        self.numeric_domain
    }
}

impl Default for InputDomain {
    fn default() -> Self {
        Self::POSTGRES
    }
}

#[cfg(test)]
mod tests;
