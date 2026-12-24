use std::cmp::Ordering;
use std::collections::BTreeMap;

use sqlws_ir::numeric::MAX_FRACTIONAL_DIGITS;
use sqlws_ir::{
    CellValue, ColumnName, Decimal, Numeric, ParameterValues, Row, TableInstance, TableName,
};

#[derive(Debug, Clone, Copy)]
pub struct World<'a> {
    subject: &'a TableInstance,
    comparison: Option<&'a TableInstance>,
    counted: Option<&'a [TableInstance]>,
    tables: &'a BTreeMap<TableName, TableInstance>,
    parameters: Option<&'a ParameterValues>,
}

impl<'a> World<'a> {
    #[must_use]
    pub const fn new(
        subject: &'a TableInstance,
        tables: &'a BTreeMap<TableName, TableInstance>,
    ) -> Self {
        Self { subject, comparison: None, counted: None, tables, parameters: None }
    }

    #[must_use]
    pub const fn with_parameters(mut self, parameters: &'a ParameterValues) -> Self {
        self.parameters = Some(parameters);
        self
    }

    pub(crate) const fn parameters(&self) -> Option<&'a ParameterValues> {
        self.parameters
    }

    #[must_use]
    pub const fn with_comparison(mut self, comparison: &'a TableInstance) -> Self {
        self.comparison = Some(comparison);
        self
    }

    /// # Errors
    /// Returns an error if no second query result was supplied.
    pub fn comparison(&self) -> Result<&'a TableInstance, WorldError> {
        self.comparison.ok_or(WorldError::MissingComparison)
    }

    /// Adds the rows that each aggregate behind an output column reads, one table for each.
    #[must_use]
    pub const fn with_counted(mut self, counted: &'a [TableInstance]) -> Self {
        self.counted = Some(counted);
        self
    }

    pub(crate) fn counted(&self) -> Result<&'a [TableInstance], WorldError> {
        self.counted.ok_or(WorldError::MissingCountedRows)
    }

    #[must_use]
    pub const fn subject(&self) -> &'a TableInstance {
        self.subject
    }

    /// # Errors
    /// Returns [`WorldError::MissingTable`] when the world holds no table of that name.
    pub fn table(&self, name: &TableName) -> Result<&'a TableInstance, WorldError> {
        self.tables.get(name).ok_or_else(|| WorldError::MissingTable(name.clone()))
    }
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum WorldError {
    #[error("missing assignment for parameter ${0}")]
    MissingParameter(std::num::NonZeroUsize),
    #[error("assignment does not match the type or nullability of parameter ${0}")]
    InvalidParameter(std::num::NonZeroUsize),
    #[error("the world needs the second query result for comparison")]
    MissingComparison,
    #[error("the world needs the rows behind each aggregate")]
    MissingCountedRows,
    #[error("the world holds no table `{0}`")]
    MissingTable(TableName),
    #[error("the rows hold no column `{0}`")]
    MissingColumn(ColumnName),
    #[error("column `{column}` holds {value:?}, which cannot be summed")]
    NotSummable { column: ColumnName, value: CellValue },
    #[error("column `{column}` holds NaN or an infinity, which has no exact sum")]
    NonFinite { column: ColumnName },
    #[error("the exact sum overflows")]
    Overflow,
    #[error("cannot compare {left:?} with {right:?}")]
    NotComparable { left: CellValue, right: CellValue },
    #[error("cannot do arithmetic on {value:?}")]
    NotArithmetic { value: CellValue },
    #[error("{value:?} is not a boolean")]
    NotBoolean { value: CellValue },
    #[error("PostgreSQL raises an error when it casts {value} to this type")]
    CastRaises { value: Numeric },
}

pub(crate) fn cells<'a>(
    rows: &'a TableInstance,
    column: &ColumnName,
) -> Result<Vec<&'a CellValue>, WorldError> {
    let index = column_index(rows, column)?;
    rows.rows.iter().map(|row| cell(row, index, column)).collect()
}

pub(crate) fn key_rows<'a>(
    rows: &'a TableInstance,
    columns: &[ColumnName],
) -> Result<Vec<Vec<&'a CellValue>>, WorldError> {
    let located = columns.iter().map(|column| Ok((column_index(rows, column)?, column)));
    let indexes = located.collect::<Result<Vec<_>, WorldError>>()?;
    rows.rows
        .iter()
        .map(|row| indexes.iter().map(|&(index, column)| cell(row, index, column)).collect())
        .collect()
}

fn column_index(rows: &TableInstance, column: &ColumnName) -> Result<usize, WorldError> {
    rows.column_index(column).ok_or_else(|| WorldError::MissingColumn(column.clone()))
}

fn cell<'a>(row: &'a Row, index: usize, column: &ColumnName) -> Result<&'a CellValue, WorldError> {
    row.cells.get(index).ok_or_else(|| WorldError::MissingColumn(column.clone()))
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Total {
    units: i128,
    scale: u32,
}

impl Total {
    pub(crate) const ZERO: Self = Self { units: 0, scale: 0 };
    pub(crate) const ONE: Self = Self { units: 1, scale: 0 };

    pub(crate) fn compare(self, other: Self) -> Result<Ordering, WorldError> {
        let scale = self.scale.max(other.scale);
        Ok(self.units_at_scale(scale)?.cmp(&other.units_at_scale(scale)?))
    }

    pub(crate) fn of_decimal(decimal: &Decimal) -> Result<Self, WorldError> {
        let (numerator, denominator) = decimal.to_rational_parts();
        let units = numerator.parse::<i128>().map_err(|_| WorldError::Overflow)?;
        let digits = denominator.len().checked_sub(1).ok_or(WorldError::Overflow)?;
        let scale = u32::try_from(digits).map_err(|_| WorldError::Overflow)?;
        Ok(Self { units, scale })
    }

    fn units_at_scale(self, scale: u32) -> Result<i128, WorldError> {
        let extra_digits = scale.checked_sub(self.scale).ok_or(WorldError::Overflow)?;
        let factor = 10_i128.checked_pow(extra_digits).ok_or(WorldError::Overflow)?;
        self.units.checked_mul(factor).ok_or(WorldError::Overflow)
    }

    pub(crate) fn plus(self, other: Self) -> Result<Self, WorldError> {
        let scale = self.scale.max(other.scale);
        let units = self.units_at_scale(scale)?.checked_add(other.units_at_scale(scale)?);
        Ok(Self { units: units.ok_or(WorldError::Overflow)?, scale })
    }

    // PostgreSQL: rounds a product half away from zero to at most 16383 fractional digits.
    pub(crate) fn times(self, other: Self) -> Result<Self, WorldError> {
        let units = self.units.checked_mul(other.units).ok_or(WorldError::Overflow)?;
        let scale = self.scale.checked_add(other.scale).ok_or(WorldError::Overflow)?;
        let extra = scale.saturating_sub(MAX_FRACTIONAL_DIGITS);
        if extra == 0 {
            return Ok(Self { units, scale });
        }
        let units =
            10_i128.checked_pow(extra).map_or(0, |unit| units / unit + (units % unit) / (unit / 2));
        Ok(Self { units, scale: MAX_FRACTIONAL_DIGITS })
    }

    pub(crate) fn to_decimal(self) -> Result<Decimal, WorldError> {
        let digits = self.units.unsigned_abs().to_string();
        let length = i64::try_from(digits.len()).map_err(|_| WorldError::Overflow)?;
        let exponent = length - i64::from(self.scale);
        Decimal::from_parts(self.units.is_negative(), &digits, exponent)
            .map_err(|_| WorldError::Overflow)
    }
}

pub(crate) fn count(rows: &TableInstance) -> Result<Total, WorldError> {
    let units = i128::try_from(rows.rows.len()).map_err(|_| WorldError::Overflow)?;
    Ok(Total { units, scale: 0 })
}

pub(crate) fn sum(rows: &TableInstance, column: &ColumnName) -> Result<Total, WorldError> {
    summands(rows, column)?.into_iter().try_fold(Total::ZERO, |total, addend| {
        addend.map_or(Ok(total), |addend| total.plus(addend))
    })
}

pub(crate) fn summands(
    rows: &TableInstance,
    column: &ColumnName,
) -> Result<Vec<Option<Total>>, WorldError> {
    cells(rows, column)?.into_iter().map(|cell| summand(cell, column)).collect()
}

fn summand(cell: &CellValue, column: &ColumnName) -> Result<Option<Total>, WorldError> {
    match cell {
        CellValue::Null => Ok(None),
        CellValue::Int(units) => Ok(Some(Total { units: *units, scale: 0 })),
        CellValue::Numeric(Numeric::Finite(decimal)) => Total::of_decimal(decimal).map(Some),
        CellValue::Numeric(Numeric::NegInfinity | Numeric::Infinity | Numeric::NaN) => {
            Err(WorldError::NonFinite { column: column.clone() })
        }
        CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::Timestamp(_)
        | CellValue::TimestampTz(_)
        | CellValue::Opaque(_) => {
            Err(WorldError::NotSummable { column: column.clone(), value: cell.clone() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::table_instance;

    fn decimal(text: &str) -> Decimal {
        Decimal::from_plain_str(text).unwrap()
    }

    fn total(text: &str) -> Total {
        Total::of_decimal(&decimal(text)).unwrap()
    }

    #[test]
    fn products_are_exact_until_postgresql_rounds_them_half_away_from_zero() {
        let scaled = |units, scale| Total { units, scale };
        let last = MAX_FRACTIONAL_DIGITS;
        for (left, right, expected) in [
            (total("2.5"), total("-0.4"), Ok(total("-1"))),
            (total("0"), total("-7.25"), Ok(Total::ZERO)),
            (total("12.34"), Total::ONE, Ok(total("12.34"))),
            (scaled(3, last - 1), scaled(7, 1), Ok(scaled(21, last))),
            (scaled(1, last), scaled(14, 1), Ok(scaled(1, last))),
            (scaled(1, last), scaled(15, 1), Ok(scaled(2, last))),
            (scaled(-1, last), scaled(14, 1), Ok(scaled(-1, last))),
            (scaled(-1, last), scaled(15, 1), Ok(scaled(-2, last))),
            (scaled(1, last), scaled(4, 1), Ok(Total::ZERO)),
            (scaled(-1, last), scaled(5, 1), Ok(scaled(-1, last))),
            (scaled(1, 10_000), scaled(1, 10_000), Ok(Total::ZERO)),
            (scaled(i128::MAX, last), scaled(1, 38), Ok(scaled(2, last))),
            (scaled(i128::MAX, 0), scaled(2, 0), Err(WorldError::Overflow)),
            (scaled(1, u32::MAX), scaled(1, 1), Err(WorldError::Overflow)),
        ] {
            let product = left.times(right).and_then(Total::to_decimal);
            assert_eq!(product, expected.and_then(Total::to_decimal), "{left:?} * {right:?}");
        }
    }

    #[test]
    fn count_reads_rows_and_summands_check_the_column_even_when_empty() {
        let (a, zz) = (ColumnName::new("a"), ColumnName::new("zz"));
        let empty = table_instance("a", "");
        let addends = summands(&table_instance("a", "2, NULL, -1"), &a).unwrap();
        let decimals: Vec<_> = addends.iter().map(|addend| addend.map(Total::to_decimal)).collect();

        for (rows, expected) in [("1, NULL, 1", "3"), ("", "0")] {
            let counted = count(&table_instance("a", rows)).unwrap();
            assert_eq!(counted.compare(total(expected)), Ok(Ordering::Equal), "{rows:?}");
        }
        assert_eq!(summands(&empty, &zz).err(), Some(WorldError::MissingColumn(zz.clone())));
        assert_eq!(summands(&empty, &a).unwrap().len(), 0);
        assert_eq!(decimals, [Some(Ok(decimal("2"))), None, Some(Ok(decimal("-1")))]);
    }

    #[test]
    fn world_reads_only_the_exact_table_name() {
        let subject = TableInstance::default();
        let billing = TableName::qualified("billing", "orders");
        let tables = BTreeMap::from([(billing.clone(), TableInstance::default())]);
        let no_tables = BTreeMap::new();
        let world = World::new(&subject, &tables);

        assert_eq!(world.table(&billing), Ok(&TableInstance::default()));
        assert_eq!(world.subject(), &subject);
        for (world, missing) in [(world, "orders"), (World::new(&subject, &no_tables), "nope")] {
            let missing = TableName::public(missing);
            assert_eq!(world.table(&missing), Err(WorldError::MissingTable(missing.clone())));
        }
    }

    #[test]
    fn world_keeps_the_comparison_and_the_parameters_in_either_order() {
        let (subject, peer) = (table_instance("a", "1"), table_instance("a", ""));
        let tables = BTreeMap::new();
        let parameters = ParameterValues::from([(std::num::NonZeroUsize::MIN, CellValue::Null)]);
        let bare = World::new(&subject, &tables);

        assert_eq!(bare.comparison(), Err(WorldError::MissingComparison));
        assert_eq!(bare.parameters(), None);
        for world in [
            bare.with_comparison(&peer).with_parameters(&parameters),
            bare.with_parameters(&parameters).with_comparison(&peer),
        ] {
            assert_eq!(world.subject(), &subject);
            assert_eq!(world.comparison(), Ok(&peer));
            assert_eq!(world.parameters(), Some(&parameters));
        }
    }

    #[test]
    fn world_keeps_the_counted_rows_and_reports_when_they_are_missing() {
        let subject = table_instance("total", "3");
        let counted = [table_instance("a", "1, 2"), table_instance("a", "")];
        let tables = BTreeMap::new();
        let bare = World::new(&subject, &tables);

        assert_eq!(bare.counted(), Err(WorldError::MissingCountedRows));
        assert_eq!(bare.with_counted(&counted).counted(), Ok(counted.as_slice()));
        assert_eq!(bare.with_counted(&[]).counted(), Ok([].as_slice()));
    }

    #[test]
    fn total_turns_back_into_the_same_decimal_and_adds_exactly_across_scales() {
        for text in ["0", "7", "12.5", "-0.005", "-1200", "170141183460469231731687303715884105727"]
        {
            assert_eq!(total(text).to_decimal(), Ok(decimal(text)), "{text}");
        }
        for (left, right, sum) in [("1.25", "-0.5", "0.75"), ("0.1", "-0.10", "0")] {
            assert_eq!(total(left).plus(total(right)).unwrap().to_decimal(), Ok(decimal(sum)));
        }
        let largest = total("170141183460469231731687303715884105727");
        assert_eq!(largest.plus(total("1")).err(), Some(WorldError::Overflow));
    }

    #[test]
    fn sum_is_exact_and_reads_no_rows_as_zero() {
        let total = |rows| sum(&table_instance("a", rows), &ColumnName::new("a")).unwrap();
        let order = |left, right| total(left).compare(total(right)).unwrap();
        assert!(order("3", "1.5, 1.5").is_eq());
        assert!(order("0.1, 0.2", "0.30").is_eq());
        assert!(order("", "NULL, NULL").is_eq());
        assert!(order("0", "").is_eq());
        assert!(order("-0.5", "").is_lt());
        assert!(order("2.01", "2").is_gt());
    }

    #[test]
    fn sum_reports_overflow_non_finite_cells_and_cells_it_cannot_add() {
        let (a, b) = (ColumnName::new("a"), ColumnName::new("b"));
        let text = CellValue::Text(String::from("x"));
        let cases = [
            ("170141183460469231731687303715884105727, 1", &a, WorldError::Overflow),
            ("x", &a, WorldError::NotSummable { column: a.clone(), value: text }),
            ("", &b, WorldError::MissingColumn(b.clone())),
        ];
        for (rows, column, expected) in cases {
            assert_eq!(sum(&table_instance("a", rows), column).err(), Some(expected));
        }
        let summed = sum(&table_instance("a", "1, NaN"), &a);
        assert!(matches!(summed, Err(WorldError::NonFinite { .. })), "{summed:?}");
    }
}
