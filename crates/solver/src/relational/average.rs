use sqlws_ir::{NumericTypmod, SortDirection, SqlType};
use z3::ast::{Ast, Bool, Int, Real};

use crate::error::{Result, SolverError};
use crate::sym::{NumericKind, SymNumeric, SymTable, SymVal};
use crate::z3_ops::{pow10_int, real_zero};

use super::aggregate::{AggEncoder, GroupView};

const BASE: u64 = 10_000;
const DIGITS: i32 = 4;
const SIGNIFICANT_DIGITS: i32 = 16;
const MAX_SCALE: i32 = 1000;

#[derive(Clone, Copy)]
enum Source {
    GroupingKey,
    Integer,
    Decimal(NumericTypmod),
}

#[derive(Clone, Copy)]
pub(super) struct Average {
    column: usize,
    source: Source,
}

impl Average {
    pub(super) fn resolve(table: &SymTable, column: usize, group_keys: &[usize]) -> Result<Self> {
        let meta = table.schema.columns.get(column);
        let meta = meta.ok_or_else(|| SolverError::invariant("missing AVG column"))?;
        let source = match meta.ty.sql {
            SqlType::Int => Source::Integer,
            SqlType::Numeric => Source::Decimal(
                meta.ty.typmod.ok_or_else(|| SolverError::invariant("unknown AVG scale"))?,
            ),
            SqlType::Bool
            | SqlType::Text
            | SqlType::Date
            | SqlType::Timestamp
            | SqlType::TimestampTz
            | SqlType::Opaque => {
                return Err(SolverError::invariant(format!("AVG over {}", meta.ty.sql)));
            }
        };
        let source = if group_keys.contains(&column) { Source::GroupingKey } else { source };
        Ok(Self { column, source })
    }

    fn mean(self, group: &GroupView<'_>) -> Result<SymNumeric> {
        let typmod = match self.source {
            // Every member has the representative key, including in the all-NULL group.
            Source::GroupingKey => return group.representative()?.val(self.column)?.to_numeric(),
            Source::Integer => None,
            Source::Decimal(typmod) => Some(typmod),
        };
        let mut sum = group.sum(self.column)?.to_numeric()?;
        if group.len() > 1 {
            let count = group.count(self.column, false)?;
            let bound = u64::try_from(group.len())
                .map_err(|_| SolverError::invariant("AVG row count exceeds u64"))?;
            let mean = divide(&sum.val.finite, &count.val, bound, typmod);
            let endpoint = |direction| -> Result<Real> {
                Ok(group.extreme(self.column, direction)?.to_numeric()?.val.finite)
            };
            // PostgreSQL keeps at least the input scale. Rounding fixes both finite
            // endpoints, so even a rounded mean stays within the member interval.
            let low = endpoint(SortDirection::Asc)?;
            let high = endpoint(SortDirection::Desc)?;
            let bounded = mean.lt(&low).ite(&low, &mean.gt(&high).ite(&high, &mean));
            sum.val.finite = sum.val.is_kind(NumericKind::Finite).ite(&bounded, &real_zero());
        }
        Ok(sum)
    }
}

impl AggEncoder for Average {
    fn finalize(&self, group: &GroupView<'_>) -> Result<SymVal> {
        self.mean(group).map(SymVal::Numeric)
    }
}

fn divide(total: &Real, count: &Int, bound: u64, typmod: Option<NumericTypmod>) -> Real {
    choose_count(count, 1, bound, &|n| rounded_quotient(total, n, typmod))
}

fn choose_count(count: &Int, low: u64, high: u64, value: &impl Fn(u64) -> Real) -> Real {
    if low == high {
        return value(low);
    }
    let middle = low.midpoint(high);
    let lower = choose_count(count, low, middle, value);
    let upper = choose_count(count, middle + 1, high, value);
    count.le(Int::from_u64(middle)).ite(&lower, &upper)
}

fn rounded_quotient(total: &Real, count: u64, typmod: Option<NumericTypmod>) -> Real {
    if count == 1 {
        return total.clone();
    }
    let scale = typmod.map_or(0, |m| m.scale().max(0).unsigned_abs());
    let integer_digits = typmod.map(|m| i32::from(m.precision()) - i32::from(m.scale()));
    let (cutoff, count_weight) = leading_cutoff(count);
    let minimum = i32::from(scale);
    let magnitude = total.lt(real_zero()).ite(&(-total), total);
    let units = total * pow10_int(u32::from(scale)).to_real();
    let at_scale = |places: i32| {
        let factor = pow10_int((places - minimum).unsigned_abs());
        let rounded = rounded_multiple(&units, &factor, count);
        (rounded / pow10_int(places.unsigned_abs()).to_real()).simplify()
    };
    let mut weight = -i32::from(scale.div_ceil(4)) - count_weight - 1;
    let mut places = display_scale(weight, minimum);
    let mut rounded = at_scale(places);
    while places > minimum {
        weight += 1;
        // For numeric(p,s), |sum| < count × 10^(p-s). The next PostgreSQL
        // weight threshold is at least count × 10^(4 × weight).
        if integer_digits.is_some_and(|digits| DIGITS * weight >= digits) {
            break;
        }
        let next = display_scale(weight, minimum);
        if next != places {
            let other = at_scale(next);
            if other != rounded {
                let use_next = reaches_weight(&magnitude, &cutoff, weight);
                rounded = use_next.ite(&other, &rounded);
            }
            places = next;
        }
    }
    rounded
}

fn rounded_multiple(units: &Real, factor: &Int, count: u64) -> Real {
    // Fixed-scale inputs sum to an integral number of units. With a nonnegative
    // remainder, PostgreSQL rounds half ties up for positive sums and down for negative sums.
    let divisor = Int::from_u64(count);
    let scaled = units * factor.to_real();
    let residue = factor.modulo(&divisor).simplify();
    if residue.as_u64() == Some(0) {
        return scaled / divisor.to_real();
    }
    let remainder = (units.to_int() * residue).modulo(&divisor);
    let twice = &remainder * Int::from_u64(2);
    let positive_tie = Bool::and(&[twice.eq(&divisor), units.ge(real_zero())]);
    let round_up = Bool::or(&[twice.gt(&divisor), positive_tie]);
    let adjustment = round_up.ite(&(&divisor - &remainder), &(-&remainder));
    (scaled + adjustment.to_real()) / divisor.to_real()
}

// PostgreSQL compares the first nonzero base-10000 digits and reduces the quotient
// weight by one on a tie. A count of 10001 therefore has the same cutoff as 19999.
fn leading_cutoff(count: u64) -> (Real, i32) {
    let mut weight = 0;
    let mut place = 1;
    while place <= count / BASE {
        weight += 1;
        place *= BASE;
    }
    let next_digit = Int::from_u64(count / place + 1);
    ((next_digit * Int::from_u64(place)).to_real(), weight)
}

fn reaches_weight(sum: &Real, cutoff: &Real, weight: i32) -> Bool {
    let factor = pow10_int((DIGITS * weight).unsigned_abs()).to_real();
    if weight < 0 { (sum * factor).ge(cutoff) } else { sum.ge(cutoff * factor) }
}

fn display_scale(weight: i32, minimum: i32) -> i32 {
    (SIGNIFICANT_DIGITS - DIGITS * weight).clamp(minimum, MAX_SCALE)
}

#[cfg(test)]
mod tests {
    use sqlws_ir::NumericTypmod;
    use z3::ast::{Ast, Bool, Int, Real};

    use crate::test_support::{
        assert_numeric_eq, eval_z3_bool, int_val, numeric_sym, numeric_val, sym_row,
    };

    use sqlws_ir::{ColumnName, OutputColumn, SqlType};

    use super::{Average, GroupView, Source, divide, leading_cutoff, pow10_int, rounded_multiple};
    use crate::sym::{SymNumeric, SymRow};

    fn evaluate(average: Average, rows: &[SymRow], members: &[Bool]) -> SymNumeric {
        let ty = if let Source::Integer = average.source { SqlType::Int } else { SqlType::Numeric };
        let meta = OutputColumn {
            qualifier: None,
            name: ColumnName::new("v"),
            ty: ty.into(),
            nullable: true,
        };
        let schema = [meta];
        average.mean(&GroupView::new(&schema, rows, members.to_vec())).unwrap()
    }

    fn assert_rounding(count: u64, places: u32) {
        let factor = pow10_int(places);
        for units in 0..=count {
            let n = Int::from_u64(units).to_real();
            let quotient = &n * factor.to_real() / Int::from_u64(count).to_real();
            let expected = (quotient + Real::from_rational(1, 2)).to_int().to_real();
            let got = rounded_multiple(&n, &factor, count);
            assert_eq!(got.eq(&expected).simplify().as_bool(), Some(true));
            let negative = rounded_multiple(&(-n), &factor, count);
            assert_eq!(negative.eq(-expected).simplify().as_bool(), Some(true));
        }
    }

    #[test]
    fn average_uses_the_same_half_up_rule_for_every_remainder() {
        for count in [1, 2, 3, 4, 5, 6, 7, 11] {
            for places in [0, 1, 2, 20] {
                assert_rounding(count, places);
            }
        }
    }

    #[test]
    fn average_matches_postgresql_at_decimal_and_weight_boundaries() {
        for (sum, count, scale, expected) in [
            ("1", 3, 0, "0.33333333333333333333"),
            ("4", 3, 0, "1.3333333333333333"),
            ("3.99", 3, 2, "1.33"),
            ("4.01", 3, 2, "1.3366666666666667"),
            ("40001", 3, 0, "13333.666666666667"),
            ("0.00001", 3, 5, "0.000003333333333333333333"),
            ("1", 3, 24, "0.333333333333333333333333"),
            ("-1000", 3, 0, "-333.3333333333333333"),
            ("200000000000000001", 2, 0, "100000000000000001"),
            ("-200000000000000001", 2, 0, "-100000000000000001"),
            ("200000000000000001", 2, 2, "100000000000000000.5"),
            ("4000000000000", 3, 0, "1333333333333.3333"),
            ("3999999999998", 3, 0, "1333333333332.66666667"),
        ] {
            let typmod = (scale != 0).then(|| NumericTypmod::new(40, scale).unwrap());
            let actual = divide(&numeric_sym(sum).finite, &Int::from_u64(count), 5, typmod);
            let equal = actual.eq(numeric_sym(expected).finite).simplify();
            assert_eq!(equal.as_bool(), Some(true), "sum {sum}, count {count}, scale {scale}");
        }
    }

    #[test]
    fn average_precision_bound_preserves_the_result_at_the_largest_finite_inputs() {
        for (precision, scale, sum) in [
            (4, 0, "29997"),
            (6, 2, "-29999.96"),
            (3, 7, "0.0002996"),
            (4, -2, "-2999700"),
            (20, 2, "2999999999999999999.96"),
        ] {
            let total = numeric_sym(sum).finite;
            let count = Int::from_u64(3);
            let narrow = Some(NumericTypmod::new(precision, scale).unwrap());
            let wide = Some(NumericTypmod::new(1000, scale).unwrap());
            let expected = divide(&total, &count, 3, wide);
            assert_eq!(
                divide(&total, &count, 3, narrow).eq(expected).simplify().as_bool(),
                Some(true)
            );
        }
    }

    #[test]
    fn average_uses_the_first_base_10000_digit_of_the_actual_count() {
        for (count, threshold) in [
            (1, 2),
            (9999, 10000),
            (10000, 20000),
            (10001, 20000),
            (19999, 20000),
            (20000, 30000),
            (100_000_000, 200_000_000),
        ] {
            let (cutoff, _) = leading_cutoff(count);
            assert_eq!(
                cutoff.eq(Int::from_u64(threshold).to_real()).simplify().as_bool(),
                Some(true)
            );
        }
    }

    #[test]
    fn average_skips_nulls_and_nonmembers_in_both_sum_and_count() {
        let average = Average { column: 0, source: Source::Integer };
        let rows = [Some(1), None, Some(2), Some(8)].map(|n| sym_row(true, vec![int_val(n)]));
        let members = [true, true, true, false].map(Bool::from_bool);
        let mean = evaluate(average, &rows, &members);
        assert!(!eval_z3_bool(&mean.is_null));
        assert_numeric_eq(&mean.val, "1.5");
        let none = [false, true, false, false].map(Bool::from_bool);
        assert!(eval_z3_bool(&evaluate(average, &rows, &none).is_null));
    }

    #[test]
    fn average_of_a_null_group_key_is_null() {
        let key = Average { column: 0, source: Source::GroupingKey };
        let rows =
            [sym_row(true, vec![numeric_val(None)]), sym_row(true, vec![numeric_val(Some("5"))])];
        let mean = evaluate(key, &rows, &[true, false].map(Bool::from_bool));
        assert!(eval_z3_bool(&mean.is_null));
    }

    #[test]
    fn average_negative_declared_scale_means_integer_units() {
        let average =
            Average { column: 0, source: Source::Decimal(NumericTypmod::new(2, -3).unwrap()) };
        let rows = ["-1000", "0", "0"].map(|n| sym_row(true, vec![numeric_val(Some(n))]));
        let mean = evaluate(average, &rows, &[true; 3].map(Bool::from_bool));
        assert_numeric_eq(&mean.val, "-333.3333333333333333");
    }

    #[test]
    fn average_rounds_within_fixed_scale_endpoints_and_keeps_nan() {
        let average =
            Average { column: 0, source: Source::Decimal(NumericTypmod::new(22, 2).unwrap()) };
        let rows =
            [Some("100000000000000000.00"), Some("100000000000000000.01"), None, Some("NaN")]
                .map(|v| sym_row(true, vec![numeric_val(v)]));
        for (mask, expected) in [
            ([true, true, true, false], "100000000000000000.01"),
            ([true, false, true, false], "100000000000000000"),
            ([true, true, true, true], "NaN"),
        ] {
            let result = evaluate(average, &rows, &mask.map(Bool::from_bool));
            assert!(!eval_z3_bool(&result.is_null));
            assert_numeric_eq(&result.val, expected);
        }
        let mask = [false, false, true, false].map(Bool::from_bool);
        assert!(eval_z3_bool(&evaluate(average, &rows, &mask).is_null));
    }
}
