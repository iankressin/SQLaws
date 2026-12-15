use sqlws_ir::{ColumnRef, NumericTypmod, SortDirection, SqlType};
use z3::ast::Bool;

use crate::error::{Result, SolverError};
use crate::scalar::sort_less;
use crate::sym::{SymInt, SymRow, SymTable, SymVal};

#[derive(Clone, Copy)]
pub(super) struct Extremum {
    pub(super) column: usize,
    pub(super) direction: SortDirection,
    pub(super) ty: SqlType,
    pub(super) numeric_typmod: Option<NumericTypmod>,
}

impl Extremum {
    pub(super) fn resolve(
        table: &SymTable,
        name: &ColumnRef,
        direction: SortDirection,
    ) -> Result<Self> {
        let column = table.resolve(name)?;
        let meta = table
            .schema
            .get(column)
            .ok_or_else(|| SolverError::invariant("missing MIN or MAX column"))?;
        if !meta.ty.is_orderable() && meta.ty != SqlType::Text {
            return Err(SolverError::invariant(format!("MIN or MAX over {}", meta.ty)));
        }
        Ok(Self { column, direction, ty: meta.ty, numeric_typmod: meta.numeric_typmod })
    }

    pub(super) fn evaluate(self, rows: &[SymRow], members: &[Bool]) -> Result<SymVal> {
        let mut best = SymVal::null_of_type(self.ty);
        for (row, member) in rows.iter().zip(members) {
            let value = row.val(self.column)?;
            let better = match self.direction {
                SortDirection::Asc => sort_less(value, &best)?,
                SortDirection::Desc => sort_less(&best, value)?,
            };
            let take =
                Bool::and(&[member, &value.is_null().not(), &Bool::or(&[best.is_null(), &better])]);
            select(&mut best, value, &take)?;
        }
        Ok(best)
    }
}

fn select(best: &mut SymVal, value: &SymVal, take: &Bool) -> Result<()> {
    let select_int = |current: &mut SymInt, new: &SymInt| {
        current.is_null = take.ite(&new.is_null, &current.is_null);
        current.val = take.ite(&new.val, &current.val);
    };
    match best {
        SymVal::Int(cell)
        | SymVal::Date(cell)
        | SymVal::Timestamp(cell)
        | SymVal::TimestampTz(cell) => select_int(cell, value.as_int_orderable()?),
        SymVal::Text(cell) => select_int(cell, value.as_text()?),
        SymVal::Numeric(cell) => {
            let new = value.as_numeric()?;
            cell.is_null = take.ite(&new.is_null, &cell.is_null);
            cell.val.kind = take.ite(&new.val.kind, &cell.val.kind);
            cell.val.finite = take.ite(&new.val.finite, &cell.val.finite);
        }
        SymVal::Bool(_) | SymVal::Opaque(_) => {
            return Err(SolverError::invariant("invalid MIN or MAX type"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{Date, SortDirection, Timestamp};
    use z3::ast::Bool;

    use super::Extremum;
    use crate::sym::SymVal;
    use crate::test_support::{
        date_val, eval_z3_bool, int_val, numeric_val, sym_row, timestamp_val, timestamptz_val,
    };

    #[test]
    fn extrema_skip_nulls_and_nonmembers_and_preserve_special_values() {
        for (lo, hi) in [
            (int_val(Some(-1)), int_val(Some(3))),
            (date_val(Some(Date::NEG_INFINITY)), date_val(Some(Date::INFINITY))),
            (
                timestamp_val(Some(Timestamp::NEG_INFINITY)),
                timestamp_val(Some(Timestamp::INFINITY)),
            ),
            (
                timestamptz_val(Some(Timestamp::NEG_INFINITY)),
                timestamptz_val(Some(Timestamp::INFINITY)),
            ),
            (numeric_val(Some("-1.23")), numeric_val(Some("0.1"))),
            (numeric_val(Some("-Infinity")), numeric_val(Some("Infinity"))),
            (numeric_val(Some("Infinity")), numeric_val(Some("NaN"))),
        ] {
            let ty = lo.sql_type();
            let rows = [SymVal::null_of_type(ty), hi.clone(), lo.clone(), lo.clone()]
                .map(|v| sym_row(true, vec![v]));
            for (direction, expected) in [(SortDirection::Asc, &lo), (SortDirection::Desc, &hi)] {
                let op = Extremum { column: 0, ty, numeric_typmod: None, direction };
                let all = op.evaluate(&rows, &[true; 4].map(Bool::from_bool)).unwrap();
                assert!(eval_z3_bool(&all.is_not_distinct_from(expected).unwrap()));
                let only_hi =
                    op.evaluate(&rows, &[true, true, false, false].map(Bool::from_bool)).unwrap();
                assert!(eval_z3_bool(&only_hi.is_not_distinct_from(&hi).unwrap()));
                let null =
                    op.evaluate(&rows, &[true, false, false, false].map(Bool::from_bool)).unwrap();
                assert!(eval_z3_bool(null.is_null()));
                assert!(eval_z3_bool(op.evaluate(&[], &[]).unwrap().is_null()));
            }
        }
    }
}
