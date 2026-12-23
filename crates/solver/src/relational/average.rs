use sqlws_ir::{NumericTypmod, SortDirection, SqlType};
use z3::ast::{Ast, Bool, Int, Real};

use crate::error::{Result, SolverError};
use crate::sym::{FractionalDigits, NumericKind, SymNumeric, SymTable, SymVal};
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
            // SQL: GROUP BY places equal keys (and all NULLs) in one group, so AVG(key) equals the key.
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
            // PostgreSQL: keeps at least the input scale. Rounding fixes both finite
            // endpoints, so even a rounded mean stays within the member interval.
            let low = endpoint(SortDirection::Asc)?;
            let high = endpoint(SortDirection::Desc)?;
            let bounded = mean.lt(&low).ite(&low, &mean.gt(&high).ite(&high, &mean));
            sum.val.finite = sum.val.is_kind(NumericKind::Finite).ite(&bounded, &real_zero());
            sum.val.scale = None;
            sum.val.digits = FractionalDigits::at_most(MAX_SCALE.unsigned_abs());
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
        // PostgreSQL: For numeric(p,s), |sum| < count × 10^(p-s). The next PostgreSQL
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
    // PostgreSQL: Fixed-scale inputs sum to an integral number of units. With a nonnegative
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

// PostgreSQL: compares the first nonzero base-10000 digits and reduces the quotient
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
mod tests;
