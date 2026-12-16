use duckdb::types::{Decimal as DuckDbDecimal, Value};
use sqlws_ir::{CellValue, Decimal, Numeric, NumericTypmod, SqlType};

use super::error::OracleError;

const DUCKDB_DECIMAL_WIDTH: u8 = 38;

pub(super) const BOUNDED_NUMERIC_PRECISION: u16 = 18;
pub(super) const UNCONSTRAINED_NUMERIC_SCALE: u8 = 6;

pub(crate) const UNCONSTRAINED_NUMERIC_TYPE: &str = "DECIMAL(38, 6)";

// DuckDB reads a bare NUMERIC as DECIMAL(18,3) and rounds silently, so every numeric column is
// declared at DuckDB's full width with the PostgreSQL scale when the bounded domain fits 38 digits.
pub(crate) fn duckdb_numeric_scale(typmod: Option<NumericTypmod>) -> Result<u8, OracleError> {
    let Some(typmod) = typmod else {
        return Ok(UNCONSTRAINED_NUMERIC_SCALE);
    };
    let eff_precision = i32::from(typmod.precision().min(BOUNDED_NUMERIC_PRECISION));
    let max_total_digits = eff_precision - i32::from(typmod.scale().min(0));
    if max_total_digits > i32::from(DUCKDB_DECIMAL_WIDTH) {
        return Err(OracleError::UnsupportedNumericTypmod(typmod));
    }
    u8::try_from(typmod.scale().max(0))
        .ok()
        .filter(|scale| *scale <= DUCKDB_DECIMAL_WIDTH)
        .ok_or(OracleError::UnsupportedNumericTypmod(typmod))
}

pub(crate) fn duckdb_decimal_type_name(scale: u32) -> String {
    format!("DECIMAL({DUCKDB_DECIMAL_WIDTH}, {scale})")
}

pub(crate) fn numeric_value(numeric: &Numeric, column_scale: u8) -> Option<Value> {
    match numeric {
        Numeric::Finite(decimal) => finite_decimal_value(decimal, column_scale),
        Numeric::NegInfinity | Numeric::Infinity | Numeric::NaN => None,
    }
}

fn finite_decimal_value(decimal: &Decimal, column_scale: u8) -> Option<Value> {
    let (numerator, denominator) = decimal.to_rational_parts();
    let scale = u32::try_from(denominator.len().checked_sub(1)?).ok()?;
    let extra_digits = u32::from(column_scale).checked_sub(scale)?;
    let units = numerator.parse::<i128>().ok()?.checked_mul(10_i128.checked_pow(extra_digits)?)?;
    DuckDbDecimal::new(DUCKDB_DECIMAL_WIDTH, column_scale, units).ok().map(Value::Decimal)
}

pub(crate) fn decimal_cell(
    decimal: DuckDbDecimal,
    expected: Option<SqlType>,
) -> Result<CellValue, OracleError> {
    if decimal.scale() == 0 && expected == Some(SqlType::Int) {
        return Ok(CellValue::Int(decimal.value()));
    }
    let text = decimal.to_string();
    Decimal::from_plain_str(&text)
        .map(|value| CellValue::Numeric(Numeric::Finite(value)))
        .map_err(|_| OracleError::UnsupportedDuckDbValue(format!("DECIMAL text `{text}`")))
}
