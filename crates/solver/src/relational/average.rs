use sqlws_ir::{NumericTypmod, SqlType};
use z3::ast::{Bool, Int, Real};

use crate::error::{Result, SolverError};
use crate::sym::{
    SymNumeric, SymRow, SymTable, promote_int_to_numeric, sum_int_column, sum_numeric_column,
};
use crate::z3_ops::{pow10_int, real_zero};

use super::count_column;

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
    pub(super) fn resolve(
        table: &SymTable,
        column: usize,
        group_indices: &[usize],
    ) -> Result<Self> {
        let meta =
            table.schema.get(column).ok_or_else(|| SolverError::invariant("missing AVG column"))?;
        let source = match meta.ty {
            SqlType::Int => Source::Integer,
            SqlType::Numeric => Source::Decimal(
                meta.numeric_typmod.ok_or_else(|| SolverError::invariant("unknown AVG scale"))?,
            ),
            SqlType::Bool
            | SqlType::Text
            | SqlType::Date
            | SqlType::Timestamp
            | SqlType::TimestampTz
            | SqlType::Opaque => {
                return Err(SolverError::invariant(format!("AVG over {}", meta.ty)));
            }
        };
        let source = if group_indices.contains(&column) { Source::GroupingKey } else { source };
        Ok(Self { column, source })
    }

    pub(super) fn evaluate(self, rows: &[SymRow], members: &[Bool]) -> Result<SymNumeric> {
        let entries = rows.iter().zip(members);
        let (mut sum, scale) = match self.source {
            // Every member has the representative key, including in the all-NULL group.
            Source::GroupingKey => {
                let key = rows
                    .first()
                    .ok_or_else(|| SolverError::invariant("missing AVG group representative"))?;
                return key.val(self.column)?.to_numeric();
            }
            Source::Integer => (promote_int_to_numeric(&sum_int_column(entries, self.column)?), 0),
            Source::Decimal(typmod) => {
                (sum_numeric_column(entries, self.column)?, typmod.scale().max(0).unsigned_abs())
            }
        };
        if rows.len() > 1 {
            let count = count_column(rows, members, self.column)?;
            let bound = u64::try_from(rows.len())
                .map_err(|_| SolverError::invariant("AVG row count exceeds u64"))?;
            sum.val.finite = divide(&sum.val.finite, &count.val, bound, scale);
        }
        Ok(sum)
    }
}

fn divide(total: &Real, count: &Int, bound: u64, scale: u16) -> Real {
    let negative = total.lt(real_zero());
    let magnitude = negative.ite(&(-total), total);
    let ratio = quotient(&magnitude, count, 1, bound);
    let (cutoff, count_weight) = leading_cutoff(count, bound);
    let minimum = i32::from(scale);
    let mut weight = -i32::from(scale.div_ceil(4)) - count_weight - 1;
    let mut places = display_scale(weight, minimum);
    let mut rounded = round_positive(&ratio, places);
    while places > minimum {
        weight += 1;
        let next = display_scale(weight, minimum);
        if next != places {
            let use_next = reaches_weight(&magnitude, &cutoff, weight);
            rounded = use_next.ite(&round_positive(&ratio, next), &rounded);
            places = next;
        }
    }
    negative.ite(&(-&rounded), &rounded)
}

fn quotient(sum: &Real, count: &Int, low: u64, high: u64) -> Real {
    if low == high {
        return sum / Int::from_u64(low).to_real();
    }
    let middle = low.midpoint(high);
    let lower = quotient(sum, count, low, middle);
    let upper = quotient(sum, count, middle + 1, high);
    count.le(Int::from_u64(middle)).ite(&lower, &upper)
}

// PostgreSQL compares the first nonzero base-10000 digits and reduces the quotient
// weight by one on a tie. A count of 10001 therefore has the same cutoff as 19999.
fn leading_cutoff(count: &Int, bound: u64) -> (Real, i32) {
    let mut weight = 0;
    let mut place = 1;
    let mut cutoff = count + Int::from_i64(1);
    while place <= bound / BASE {
        weight += 1;
        place *= BASE;
        let unit = Int::from_u64(place);
        let next = (count / &unit + Int::from_i64(1)) * &unit;
        cutoff = count.ge(&unit).ite(&next, &cutoff);
    }
    (cutoff.to_real(), weight)
}

fn reaches_weight(sum: &Real, cutoff: &Real, weight: i32) -> Bool {
    let factor = pow10_int((DIGITS * weight).unsigned_abs()).to_real();
    if weight < 0 { (sum * factor).ge(cutoff) } else { sum.ge(cutoff * factor) }
}

fn display_scale(weight: i32, minimum: i32) -> i32 {
    (SIGNIFICANT_DIGITS - DIGITS * weight).clamp(minimum, MAX_SCALE)
}

fn round_positive(ratio: &Real, places: i32) -> Real {
    let factor = pow10_int(places.unsigned_abs()).to_real();
    let shifted = ratio * &factor + Real::from_rational(1, 2);
    shifted.to_int().to_real() / factor
}

#[cfg(test)]
mod tests {
    use sqlws_ir::NumericTypmod;
    use z3::ast::{Ast, Bool, Int};

    use crate::test_support::{
        assert_numeric_eq, eval_z3_bool, int_val, numeric_sym, numeric_val, sym_row,
    };

    use super::{Average, Source, divide, leading_cutoff};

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
            let actual = divide(&numeric_sym(sum).finite, &Int::from_u64(count), 5, scale);
            let equal = actual.eq(numeric_sym(expected).finite).simplify();
            assert_eq!(equal.as_bool(), Some(true), "sum {sum}, count {count}, scale {scale}");
        }
    }

    #[test]
    fn average_uses_the_first_base_10000_digit_of_the_actual_count() {
        for (count, threshold) in [
            (1, 2),
            (9999, 10000),
            (10000, 20000),
            (19999, 20000),
            (20000, 30000),
            (100_000_000, 200_000_000),
        ] {
            let (cutoff, _) = leading_cutoff(&Int::from_u64(count), 200_000_000);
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
        let mean = average.evaluate(&rows, &members).unwrap();
        assert!(!eval_z3_bool(&mean.is_null));
        assert_numeric_eq(&mean.val, "1.5");
        let none = [false, true, false, false].map(Bool::from_bool);
        assert!(eval_z3_bool(&average.evaluate(&rows, &none).unwrap().is_null));
    }

    #[test]
    fn average_of_a_null_group_key_is_null() {
        let key = Average { column: 0, source: Source::GroupingKey };
        let rows =
            [sym_row(true, vec![numeric_val(None)]), sym_row(true, vec![numeric_val(Some("5"))])];
        let mean = key.evaluate(&rows, &[true, false].map(Bool::from_bool)).unwrap();
        assert!(eval_z3_bool(&mean.is_null));
    }

    #[test]
    fn average_negative_declared_scale_means_integer_units() {
        let average =
            Average { column: 0, source: Source::Decimal(NumericTypmod::new(2, -3).unwrap()) };
        let rows = ["-1000", "0", "0"].map(|n| sym_row(true, vec![numeric_val(Some(n))]));
        let mean = average.evaluate(&rows, &[true; 3].map(Bool::from_bool)).unwrap();
        assert_numeric_eq(&mean.val, "-333.3333333333333333");
    }
}
