use super::InputDomainError::{
    EmptyTimestampRange, InfiniteTimestampBound, NumericPrecisionOutOfRange,
    NumericScaleExceedsPrecision,
};
use super::{InputDomain, NumericDomain};
use crate::test_support::*;

fn bounds(domain: InputDomain) -> (Timestamp, Timestamp) {
    (domain.finite_timestamp_min(), domain.finite_timestamp_max())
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
        let domain = InputDomain::POSTGRES.with_bounded_numeric(max_precision, unconstrained_scale);
        assert_eq!(domain, Err(error));
    }
}

#[test]
fn default_is_postgresql_and_narrowing_rejects_infinite_bounds_and_empty_ranges_readably() {
    let domain = InputDomain::default();
    assert_eq!(domain, InputDomain::POSTGRES);
    assert_eq!(bounds(domain), (Timestamp::MIN, Timestamp::MAX));
    assert_eq!(domain.numeric_domain(), NumericDomain::Postgres);
    let full = InputDomain::with_finite_timestamp_range(Timestamp::MIN, Timestamp::MAX);
    assert_eq!(full, Ok(InputDomain::POSTGRES));
    let (from, until) = (civil_timestamp(1900, 1, 1, 0), civil_timestamp(2100, 1, 1, 0));
    let (earlier, noon) = (civil_timestamp(2026, 11, 1, 11), civil_timestamp(2026, 11, 1, 12));
    let (neg_inf, inf, latest) = (Timestamp::NEG_INFINITY, Timestamp::INFINITY, Timestamp::MAX);
    for (min, max, expected) in [
        (from, until, Ok((from, until))),
        (from, from, Ok((from, from))),
        (latest, latest, Ok((latest, latest))),
        (neg_inf, noon, Err(InfiniteTimestampBound { bound: neg_inf })),
        (noon, inf, Err(InfiniteTimestampBound { bound: inf })),
        (inf, neg_inf, Err(InfiniteTimestampBound { bound: inf })),
        (noon, earlier, Err(EmptyTimestampRange { min: noon, max: earlier })),
    ] {
        assert_eq!(InputDomain::with_finite_timestamp_range(min, max).map(bounds), expected);
    }
    for (error, message) in [
        (
            InfiniteTimestampBound { bound: Timestamp::INFINITY },
            "timestamp range bound infinity must be finite; -infinity and infinity stay allowed in every input domain",
        ),
        (
            EmptyTimestampRange { min: noon, max: earlier },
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
