use std::cell::RefCell;
use std::collections::BTreeMap;

use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, ColumnRef, OutputColumn, SortDirection, SqlType,
    aggregate_schema,
};
use z3::ast::Bool;

use crate::error::{Result, SolverError};
use crate::scalar::sorts_before;
use crate::sym::{SymInt, SymNumeric, SymRow, SymTable, SymVal, sum_ints, sum_numerics};

use super::average::Average;
use super::{count_true, first_occurrence, group_keys_match};

/// Encodes one aggregate function over the rows of a group.
pub(super) trait AggEncoder {
    fn finalize(&self, group: &GroupView<'_>) -> Result<SymVal>;
}

/// A subset of a group's members that aggregates over one column read.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Members {
    NonNull,
    Distinct,
}

/// The candidate rows of one group, starting with its representative, and whether each row
/// belongs to the group. Derived member sets are computed once per column.
pub(super) struct GroupView<'a> {
    schema: &'a [OutputColumn],
    rows: &'a [SymRow],
    members: Vec<Bool>,
    derived: RefCell<BTreeMap<(usize, Members), Vec<Bool>>>,
}

impl<'a> GroupView<'a> {
    pub(super) fn new(schema: &'a [OutputColumn], rows: &'a [SymRow], members: Vec<Bool>) -> Self {
        Self { schema, rows, members, derived: RefCell::default() }
    }

    fn column_type(&self, column: usize) -> Result<SqlType> {
        let meta = self.schema.get(column);
        meta.map(|meta| meta.ty.sql)
            .ok_or_else(|| SolverError::invariant("aggregate column missing"))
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

    fn derived(
        &self,
        key: (usize, Members),
        compute: impl FnOnce() -> Result<Vec<Bool>>,
    ) -> Result<Vec<Bool>> {
        if let Some(cached) = self.derived.borrow().get(&key) {
            return Ok(cached.clone());
        }
        let flags = compute()?;
        self.derived.borrow_mut().insert(key, flags.clone());
        Ok(flags)
    }

    /// Members whose value in `column` is not NULL.
    pub(super) fn non_null(&self, column: usize) -> Result<Vec<Bool>> {
        self.derived((column, Members::NonNull), || {
            let values = self.values(column)?.into_iter().zip(&self.members);
            Ok(values.map(|(value, member)| Bool::and(&[member, &value.is_null().not()])).collect())
        })
    }

    /// Non-NULL members whose value in `column` differs from every earlier non-NULL member's.
    fn distinct(&self, column: usize) -> Result<Vec<Bool>> {
        self.derived((column, Members::Distinct), || self.first_occurrences(column))
    }

    fn first_occurrences(&self, column: usize) -> Result<Vec<Bool>> {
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
    let int = |new: &SymInt, old: &SymInt| SymInt::ite(take, new, old);
    Ok(match current {
        SymVal::Int(old) => SymVal::Int(int(value.as_int_orderable()?, old)),
        SymVal::Date(old) => SymVal::Date(int(value.as_int_orderable()?, old)),
        SymVal::Timestamp(old) => SymVal::Timestamp(int(value.as_int_orderable()?, old)),
        SymVal::TimestampTz(old) => SymVal::TimestampTz(int(value.as_int_orderable()?, old)),
        SymVal::Text(old) => SymVal::Text(int(value.as_text()?, old)),
        SymVal::Numeric(old) => SymVal::Numeric(SymNumeric::ite(take, value.as_numeric()?, old)),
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
            None => count_true(group.members.iter().cloned().map(Ok))?,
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

pub(crate) fn encode_aggregate(
    input: &SymTable,
    group_by: &[ColumnRef],
    aggregates: &[AggregateExpression],
) -> Result<SymTable> {
    let keys: Vec<usize> =
        group_by.iter().map(|col_ref| input.resolve(col_ref)).collect::<Result<_>>()?;
    let encoders =
        aggregates.iter().map(|agg| encoder(input, &agg.op, &keys)).collect::<Result<Vec<_>>>()?;
    let schema = aggregate_schema(&input.schema, group_by, aggregates)?;
    let finalize = |group: &GroupView<'_>| -> Result<Vec<SymVal>> {
        encoders.iter().map(|encoder| encoder.finalize(group)).collect()
    };
    let rows = &input.rows;
    if keys.is_empty() {
        // SQL ungrouped aggregation always emits one row even when the input relation is empty.
        let members = rows.iter().map(|row| row.present.clone()).collect();
        let group = GroupView::new(&input.schema.columns, rows, members);
        let row = SymRow { present: Bool::from_bool(true), vals: finalize(&group)? };
        return Ok(SymTable { schema, rows: vec![row] });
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
            vals.extend(finalize(&GroupView::new(&input.schema.columns, candidates, members))?);
            Ok(SymRow { present, vals })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(SymTable { schema, rows: out_rows })
}
