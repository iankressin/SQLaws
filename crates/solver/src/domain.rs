use sqlws_ir::Timestamp;

/// The values the solver may choose for symbolic input cells.
///
/// [`InputDomain::POSTGRES`], the default, is every value a `PostgreSQL` column of each type can
/// store, so a proof covers every database `PostgreSQL` accepts. A narrowed domain restricts the
/// finite range of `timestamp` and `timestamptz` input cells (`NULL`, `-infinity` and `infinity`
/// stay allowed), the values of `numeric` input cells ([`NumericDomain`]), or both; every other
/// type keeps its full domain. A law proven in a narrowed domain is proven only for databases
/// whose values lie inside it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputDomain {
    finite_timestamp_min: Timestamp,
    finite_timestamp_max: Timestamp,
    numeric_domain: NumericDomain,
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
        Ok(Self {
            finite_timestamp_min: min,
            finite_timestamp_max: max,
            numeric_domain: NumericDomain::Postgres,
        })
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
mod tests {
    use sqlws_ir::Timestamp;

    use super::InputDomainError::{
        EmptyTimestampRange, InfiniteTimestampBound, NumericPrecisionOutOfRange,
        NumericScaleExceedsPrecision,
    };
    use super::{InputDomain, NumericDomain};
    use crate::test_support::civil_timestamp;

    fn bounds(domain: InputDomain) -> (Timestamp, Timestamp) {
        (domain.finite_timestamp_min(), domain.finite_timestamp_max())
    }

    #[test]
    fn default_is_postgresql_full_finite_timestamp_range() {
        let domain = InputDomain::default();
        assert_eq!(domain, InputDomain::POSTGRES);
        assert_eq!(bounds(domain), (Timestamp::MIN, Timestamp::MAX));
        assert_eq!(domain.numeric_domain(), NumericDomain::Postgres);
        let full = InputDomain::with_finite_timestamp_range(Timestamp::MIN, Timestamp::MAX);
        assert_eq!(full, Ok(InputDomain::POSTGRES));
    }

    #[test]
    fn bounded_numeric_keeps_the_timestamp_range_and_validates_precision_and_scale() {
        let (from, until) = (civil_timestamp(1900, 1, 1, 0), civil_timestamp(2100, 1, 1, 0));
        let narrowed = InputDomain::with_finite_timestamp_range(from, until).expect("valid range");
        for (max_precision, unconstrained_scale) in [(1, 0), (1, 1), (18, 6), (38, 38)] {
            let domain = narrowed.with_bounded_numeric(max_precision, unconstrained_scale);
            let numeric = NumericDomain::BoundedDecimal { max_precision, unconstrained_scale };
            let observed = domain.map(|domain| (bounds(domain), domain.numeric_domain()));
            assert_eq!(observed, Ok(((from, until), numeric)));
        }
        for (max_precision, unconstrained_scale, error) in [
            (0, 0, NumericPrecisionOutOfRange { max_precision: 0 }),
            (39, 0, NumericPrecisionOutOfRange { max_precision: 39 }),
            (u16::MAX, 0, NumericPrecisionOutOfRange { max_precision: u16::MAX }),
            (18, 19, NumericScaleExceedsPrecision { max_precision: 18, unconstrained_scale: 19 }),
        ] {
            let domain =
                InputDomain::POSTGRES.with_bounded_numeric(max_precision, unconstrained_scale);
            assert_eq!(domain, Err(error));
        }
    }

    #[test]
    fn narrowing_accepts_finite_non_empty_ranges_and_rejects_infinite_bounds_and_empty_ranges() {
        let (from, until) = (civil_timestamp(1900, 1, 1, 0), civil_timestamp(2100, 1, 1, 0));
        let (earlier, midday) =
            (civil_timestamp(2026, 11, 1, 11), civil_timestamp(2026, 11, 1, 12));
        let (neg_infinity, infinity, latest) =
            (Timestamp::NEG_INFINITY, Timestamp::INFINITY, Timestamp::MAX);
        for (min, max, expected) in [
            (from, until, Ok((from, until))),
            (from, from, Ok((from, from))),
            (latest, latest, Ok((latest, latest))),
            (neg_infinity, midday, Err(InfiniteTimestampBound { bound: neg_infinity })),
            (midday, infinity, Err(InfiniteTimestampBound { bound: infinity })),
            (infinity, neg_infinity, Err(InfiniteTimestampBound { bound: infinity })),
            (midday, earlier, Err(EmptyTimestampRange { min: midday, max: earlier })),
        ] {
            assert_eq!(InputDomain::with_finite_timestamp_range(min, max).map(bounds), expected);
        }
    }

    #[test]
    fn errors_name_the_offending_bounds() {
        let (earlier, midday) =
            (civil_timestamp(2026, 11, 1, 11), civil_timestamp(2026, 11, 1, 12));
        for (error, message) in [
            (
                InfiniteTimestampBound { bound: Timestamp::INFINITY },
                "timestamp range bound infinity must be finite; -infinity and infinity stay allowed in every input domain",
            ),
            (
                EmptyTimestampRange { min: midday, max: earlier },
                "timestamp range is empty: its minimum 2026-11-01 12:00:00 is after its maximum 2026-11-01 11:00:00",
            ),
            (
                NumericPrecisionOutOfRange { max_precision: 39 },
                "bounded numeric precision 39 must be between 1 and 38",
            ),
            (
                NumericScaleExceedsPrecision { max_precision: 18, unconstrained_scale: 19 },
                "bounded numeric scale 19 exceeds its precision 18",
            ),
        ] {
            assert_eq!(error.to_string(), message);
        }
    }
}
