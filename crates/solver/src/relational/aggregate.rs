use std::cell::RefCell;
use std::collections::BTreeMap;

use sqlws_ir::{AggArg, AggFunc, AggOp, AggregateExpression, ColumnRef, SortDirection, SqlType};
use z3::ast::Bool;

use crate::error::{Result, SolverError};
use crate::scalar::sorts_before;
use crate::sym::{SymColMeta, SymInt, SymRow, SymTable, SymVal, sum_ints, sum_numerics};

use super::average::Average;
use super::{count_true, first_occurrence, group_keys_match};

/// Encodes one aggregate function over the rows of a group.
pub(super) trait AggEncoder {
    fn finalize(&self, group: &GroupView<'_>) -> Result<SymVal>;
}

/// The candidate rows of one group, starting with its representative, and whether each row
/// belongs to the group. Derived member sets are computed once per column.
pub(super) struct GroupView<'a> {
    schema: &'a [SymColMeta],
    rows: &'a [SymRow],
    members: Vec<Bool>,
    non_null: RefCell<BTreeMap<usize, Vec<Bool>>>,
}

impl<'a> GroupView<'a> {
    pub(super) fn new(schema: &'a [SymColMeta], rows: &'a [SymRow], members: Vec<Bool>) -> Self {
        Self { schema, rows, members, non_null: RefCell::default() }
    }

    fn column_type(&self, column: usize) -> Result<SqlType> {
        let meta = self.schema.get(column);
        meta.map(|meta| meta.ty).ok_or_else(|| SolverError::invariant("aggregate column missing"))
    }

    pub(super) const fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn representative(&self) -> Result<&'a SymRow> {
        self.rows.first().ok_or_else(|| SolverError::invariant("group without representative"))
    }

    fn values(&self, column: usize) -> Result<Vec<&'a SymVal>> {
        self.rows.iter().map(|row| row.val(column)).collect()
    }

    /// Members whose value in `column` is not NULL.
    pub(super) fn non_null(&self, column: usize) -> Result<Vec<Bool>> {
        if let Some(cached) = self.non_null.borrow().get(&column) {
            return Ok(cached.clone());
        }
        let flags = self
            .values(column)?
            .into_iter()
            .zip(&self.members)
            .map(|(value, member)| Bool::and(&[member, &value.is_null().not()]))
            .collect::<Vec<_>>();
        self.non_null.borrow_mut().insert(column, flags.clone());
        Ok(flags)
    }

    /// Non-NULL members whose value in `column` differs from every earlier non-NULL member's.
    fn distinct(&self, column: usize) -> Result<Vec<Bool>> {
        let values = self.values(column)?;
        let non_null = self.non_null(column)?;
        let mut flags = Vec::with_capacity(values.len());
        for (index, (value, counted)) in values.iter().zip(&non_null).enumerate() {
            let mut repeats = Vec::with_capacity(index);
            for (earlier, earlier_counted) in values.iter().zip(&non_null).take(index) {
                repeats.push(Bool::and(&[earlier_counted, &earlier.is_not_distinct_from(value)?]));
            }
            flags.push(Bool::and(&[counted, &Bool::or(&repeats).not()]));
        }
        Ok(flags)
    }

    pub(super) fn count_rows(&self) -> Result<SymInt> {
        count_true(self.members.iter().cloned().map(Ok))
    }

    pub(super) fn count(&self, column: usize, distinct: bool) -> Result<SymInt> {
        let flags = if distinct { self.distinct(column)? } else { self.non_null(column)? };
        count_true(flags.into_iter().map(Ok))
    }

    pub(super) fn sum(&self, column: usize) -> Result<SymVal> {
        let values = self.values(column)?;
        let non_null = self.non_null(column)?;
        let counted = values.into_iter().zip(&non_null);
        match self.column_type(column)? {
            SqlType::Int => Ok(SymVal::Int(sum_ints(counted)?)),
            SqlType::Numeric => Ok(SymVal::Numeric(sum_numerics(counted)?)),
            ty @ (SqlType::Bool
            | SqlType::Text
            | SqlType::Date
            | SqlType::Timestamp
            | SqlType::TimestampTz
            | SqlType::Opaque) => {
                Err(SolverError::invariant(format!("SUM over non-summable {ty} column")))
            }
        }
    }

    /// The first non-NULL member value of `column` in `direction` order, or NULL if none.
    pub(super) fn extreme(&self, column: usize, direction: SortDirection) -> Result<SymVal> {
        let values = self.values(column)?;
        let mut best = SymVal::null_of_type(self.column_type(column)?);
        for (value, counted) in values.into_iter().zip(self.non_null(column)?) {
            let better = sorts_before(direction, value, &best)?;
            let take = Bool::and(&[&counted, &Bool::or(&[best.is_null(), &better])]);
            best = choose(&take, value, &best)?;
        }
        Ok(best)
    }
}

fn choose(take: &Bool, value: &SymVal, current: &SymVal) -> Result<SymVal> {
    let int = |new: &SymInt, old: &SymInt| SymInt {
        is_null: take.ite(&new.is_null, &old.is_null),
        val: take.ite(&new.val, &old.val),
    };
    Ok(match current {
        SymVal::Int(old) => SymVal::Int(int(value.as_int_orderable()?, old)),
        SymVal::Date(old) => SymVal::Date(int(value.as_int_orderable()?, old)),
        SymVal::Timestamp(old) => SymVal::Timestamp(int(value.as_int_orderable()?, old)),
        SymVal::TimestampTz(old) => SymVal::TimestampTz(int(value.as_int_orderable()?, old)),
        SymVal::Text(old) => SymVal::Text(int(value.as_text()?, old)),
        SymVal::Numeric(old) => {
            let new = value.as_numeric()?;
            let mut chosen = old.clone();
            chosen.is_null = take.ite(&new.is_null, &old.is_null);
            chosen.val.kind = take.ite(&new.val.kind, &old.val.kind);
            chosen.val.finite = take.ite(&new.val.finite, &old.val.finite);
            SymVal::Numeric(chosen)
        }
        SymVal::Bool(_) | SymVal::Opaque(_) => {
            return Err(SolverError::invariant("invalid MIN or MAX type"));
        }
    })
}

struct Count {
    column: Option<usize>,
    distinct: bool,
}

impl AggEncoder for Count {
    fn finalize(&self, group: &GroupView<'_>) -> Result<SymVal> {
        Ok(SymVal::Int(match self.column {
            None => group.count_rows()?,
            Some(column) => group.count(column, self.distinct)?,
        }))
    }
}

struct Sum {
    column: usize,
}

impl AggEncoder for Sum {
    fn finalize(&self, group: &GroupView<'_>) -> Result<SymVal> {
        group.sum(self.column)
    }
}

struct Extremum {
    column: usize,
    direction: SortDirection,
}

impl AggEncoder for Extremum {
    fn finalize(&self, group: &GroupView<'_>) -> Result<SymVal> {
        group.extreme(self.column, self.direction)
    }
}

fn encoder(table: &SymTable, op: &AggOp, group_keys: &[usize]) -> Result<Box<dyn AggEncoder>> {
    let column = op.column().map(|column| table.resolve(column)).transpose()?;
    let argument = || column.ok_or_else(|| SolverError::invariant(format!("{op} needs a column")));
    Ok(match op.func {
        AggFunc::Count => Box::new(Count { column, distinct: op.distinct }),
        AggFunc::Sum => Box::new(Sum { column: argument()? }),
        AggFunc::Avg => Box::new(Average::resolve(table, argument()?, group_keys)?),
        AggFunc::Min => Box::new(Extremum { column: argument()?, direction: SortDirection::Asc }),
        AggFunc::Max => Box::new(Extremum { column: argument()?, direction: SortDirection::Desc }),
    })
}

fn output_meta(table: &SymTable, agg: &AggregateExpression) -> Result<SymColMeta> {
    let argument = match &agg.op.arg {
        AggArg::Star => None,
        AggArg::Column(column) => {
            let meta = column_meta(table, column)?;
            Some((meta.ty, meta.numeric_typmod))
        }
    };
    let result = agg.op.func.result(argument, agg.op.distinct).ok_or_else(|| {
        SolverError::invariant(format!("{} over an unsupported argument", agg.op))
    })?;
    Ok(SymColMeta {
        qualifier: None,
        name: agg.alias.clone(),
        ty: result.ty,
        numeric_typmod: result.numeric_typmod,
    })
}

fn column_meta<'t>(table: &'t SymTable, column: &ColumnRef) -> Result<&'t SymColMeta> {
    let index = table.resolve(column)?;
    table.schema.get(index).ok_or_else(|| {
        SolverError::invariant(format!("aggregate column index {index} out of bounds"))
    })
}

pub(crate) fn encode_aggregate(
    input: &SymTable,
    group_by: &[ColumnRef],
    aggregates: &[AggregateExpression],
) -> Result<SymTable> {
    let keys: Vec<usize> =
        group_by.iter().map(|col_ref| input.resolve(col_ref)).collect::<Result<_>>()?;
    let encoders =
        aggregates.iter().map(|agg| encoder(input, &agg.op, &keys)).collect::<Result<Vec<_>>>()?;
    let mut schema =
        group_by.iter().map(|key| column_meta(input, key).cloned()).collect::<Result<Vec<_>>>()?;
    for agg in aggregates {
        schema.push(output_meta(input, agg)?);
    }
    let scopes = input.visible_scopes();
    let finalize = |group: &GroupView<'_>| -> Result<Vec<SymVal>> {
        encoders.iter().map(|encoder| encoder.finalize(group)).collect()
    };
    let rows = &input.rows;
    if keys.is_empty() {
        // SQL ungrouped aggregation always emits one row even when the input relation is empty.
        let members = rows.iter().map(|row| row.present.clone()).collect();
        let group = GroupView::new(&input.schema, rows, members);
        let row = SymRow { present: Bool::from_bool(true), vals: finalize(&group)? };
        return Ok(SymTable { schema, scopes, rows: vec![row] });
    }
    let same_group = |a: &SymRow, b: &SymRow| group_keys_match(a, b, &keys);
    let out_rows = rows
        .iter()
        .enumerate()
        .map(|(idx, rep)| {
            let present = first_occurrence(rows.get(..idx).unwrap_or_default(), rep, same_group)?;
            // A group's members never precede its first occurrence, so its later rows suffice.
            let candidates = rows.get(idx..).unwrap_or_default();
            let mut members = vec![rep.present.clone()];
            for later in candidates.iter().skip(1) {
                members.push(Bool::and(&[&later.present, &same_group(later, rep)?]));
            }
            let mut vals: Vec<SymVal> =
                keys.iter().map(|&col| rep.val(col).cloned()).collect::<Result<_>>()?;
            vals.extend(finalize(&GroupView::new(&input.schema, candidates, members))?);
            Ok(SymRow { present, vals })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema, scopes, rows: out_rows })
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{ColumnName, Date, SortDirection, Timestamp};
    use z3::ast::Bool;

    use super::GroupView;
    use crate::sym::{SymColMeta, SymVal};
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
            let schema = [SymColMeta {
                qualifier: None,
                name: ColumnName::new("v"),
                ty,
                numeric_typmod: None,
            }];
            let rows = [SymVal::null_of_type(ty), hi.clone(), lo.clone(), lo.clone()]
                .map(|v| sym_row(true, vec![v]));
            let extreme = |direction, members: [bool; 4]| {
                let group = GroupView::new(&schema, &rows, members.map(Bool::from_bool).to_vec());
                group.extreme(0, direction).unwrap()
            };
            for (direction, expected) in [(SortDirection::Asc, &lo), (SortDirection::Desc, &hi)] {
                let all = extreme(direction, [true; 4]);
                assert!(eval_z3_bool(&all.is_not_distinct_from(expected).unwrap()));
                let only_hi = extreme(direction, [true, true, false, false]);
                assert!(eval_z3_bool(&only_hi.is_not_distinct_from(&hi).unwrap()));
                assert!(eval_z3_bool(extreme(direction, [true, false, false, false]).is_null()));
                let empty = GroupView::new(&schema, &[], Vec::new()).extreme(0, direction).unwrap();
                assert!(eval_z3_bool(empty.is_null()));
            }
        }
    }
}
