use sqlws_ir::{Decimal, NumericTypmod, SortDirection, SqlType};
use z3::ast::{Int, Real};

use crate::error::{Result, SolverError};
use crate::rounding::rounded_quotient;
use crate::sym::{NumericKind, SymNumeric, SymTable, SymVal};
use crate::z3_ops::real_zero;

use super::aggregate::{AggEncoder, GroupView};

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
            let mean = divide(&sum.val.finite, &count.val, bound, typmod)?;
            let endpoint = |direction| -> Result<Real> {
                Ok(group.extreme(self.column, direction)?.to_numeric()?.val.finite)
            };
            // PostgreSQL: keeps at least the input scale. Rounding fixes both finite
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

fn divide(total: &Real, count: &Int, bound: u64, typmod: Option<NumericTypmod>) -> Result<Real> {
    let scale = typmod.map_or(0, |m| m.scale().max(0).unsigned_abs());
    // PostgreSQL: For numeric(p,s), |sum| < count × 10^(p-s).
    let ratio_digits = typmod.map(|m| i32::from(m.precision()) - i32::from(m.scale()));
    choose_count(count, 1, bound, &|n| {
        rounded_quotient(total, &Decimal::from_i128(i128::from(n)), scale, ratio_digits)
    })
}

fn choose_count(
    count: &Int,
    low: u64,
    high: u64,
    value: &impl Fn(u64) -> Result<Real>,
) -> Result<Real> {
    if low == high {
        return value(low);
    }
    let middle = low.midpoint(high);
    let lower = choose_count(count, low, middle, value)?;
    let upper = choose_count(count, middle + 1, high, value)?;
    Ok(count.le(Int::from_u64(middle)).ite(&lower, &upper))
}

#[cfg(test)]
mod tests;
