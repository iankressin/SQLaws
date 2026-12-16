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
        Ok(Self { finite_timestamp_min: min, finite_timestamp_max: max, ..Self::POSTGRES })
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

    use super::{InputDomain, InputDomainError, NumericDomain};
    use crate::test_support::civil_timestamp;

    #[test]
    fn default_is_postgresql_full_finite_timestamp_range() {
        let domain = InputDomain::default();
        assert_eq!(domain, InputDomain::POSTGRES);
        assert_eq!(domain.finite_timestamp_min(), Timestamp::MIN);
        assert_eq!(domain.finite_timestamp_max(), Timestamp::MAX);
        assert_eq!(domain.numeric_domain(), NumericDomain::Postgres);
        assert_eq!(
            InputDomain::with_finite_timestamp_range(Timestamp::MIN, Timestamp::MAX),
            Ok(InputDomain::POSTGRES)
        );
    }

    #[test]
    fn bounded_numeric_keeps_the_timestamp_range_and_validates_precision_and_scale() {
        let (from, until) = (civil_timestamp(1900, 1, 1, 0), civil_timestamp(2100, 1, 1, 0));
        let narrowed = InputDomain::with_finite_timestamp_range(from, until).expect("valid range");
        for (max_precision, unconstrained_scale) in [(1, 0), (1, 1), (18, 6), (38, 38)] {
            let domain = narrowed
                .with_bounded_numeric(max_precision, unconstrained_scale)
                .expect("valid bounded numeric domain");
            assert_eq!(
                (domain.finite_timestamp_min(), domain.finite_timestamp_max()),
                (from, until)
            );
            assert_eq!(
                domain.numeric_domain(),
                NumericDomain::BoundedDecimal { max_precision, unconstrained_scale }
            );
        }
        for max_precision in [0, 39, u16::MAX] {
            assert_eq!(
                InputDomain::POSTGRES.with_bounded_numeric(max_precision, 0),
                Err(InputDomainError::NumericPrecisionOutOfRange { max_precision })
            );
        }
        assert_eq!(
            InputDomain::POSTGRES.with_bounded_numeric(18, 19),
            Err(InputDomainError::NumericScaleExceedsPrecision {
                max_precision: 18,
                unconstrained_scale: 19
            })
        );
    }

    #[test]
    fn narrowing_accepts_any_finite_non_empty_range() {
        let (from, until) = (civil_timestamp(1900, 1, 1, 0), civil_timestamp(2100, 1, 1, 0));
        for (min, max) in [(from, until), (from, from), (Timestamp::MAX, Timestamp::MAX)] {
            let domain = InputDomain::with_finite_timestamp_range(min, max).expect("valid range");
            assert_eq!((domain.finite_timestamp_min(), domain.finite_timestamp_max()), (min, max));
        }
    }

    #[test]
    fn narrowing_rejects_infinite_bounds_and_empty_ranges() {
        let midday = civil_timestamp(2026, 11, 1, 12);
        for (min, max, bound) in [
            (Timestamp::NEG_INFINITY, midday, Timestamp::NEG_INFINITY),
            (midday, Timestamp::INFINITY, Timestamp::INFINITY),
            (Timestamp::INFINITY, Timestamp::NEG_INFINITY, Timestamp::INFINITY),
        ] {
            assert_eq!(
                InputDomain::with_finite_timestamp_range(min, max),
                Err(InputDomainError::InfiniteTimestampBound { bound })
            );
        }
        let earlier = civil_timestamp(2026, 11, 1, 11);
        let empty = InputDomain::with_finite_timestamp_range(midday, earlier);
        assert_eq!(empty, Err(InputDomainError::EmptyTimestampRange { min: midday, max: earlier }));
    }

    #[test]
    fn errors_name_the_offending_bounds() {
        let infinite = InputDomainError::InfiniteTimestampBound { bound: Timestamp::INFINITY };
        assert_eq!(
            infinite.to_string(),
            "timestamp range bound infinity must be finite; -infinity and infinity stay allowed in every input domain"
        );
        let empty = InputDomainError::EmptyTimestampRange {
            min: civil_timestamp(2026, 11, 1, 12),
            max: civil_timestamp(2026, 11, 1, 11),
        };
        assert_eq!(
            empty.to_string(),
            "timestamp range is empty: its minimum 2026-11-01 12:00:00 is after its maximum 2026-11-01 11:00:00"
        );
        let precision = InputDomainError::NumericPrecisionOutOfRange { max_precision: 39 };
        assert_eq!(precision.to_string(), "bounded numeric precision 39 must be between 1 and 38");
        let scale = InputDomainError::NumericScaleExceedsPrecision {
            max_precision: 18,
            unconstrained_scale: 19,
        };
        assert_eq!(scale.to_string(), "bounded numeric scale 19 exceeds its precision 18");
    }
}
