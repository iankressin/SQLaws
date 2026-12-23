use std::collections::BTreeMap;

use sqlws_ir::numeric::{MAX_FRACTIONAL_DIGITS, MAX_INTEGER_DIGITS};
use sqlws_ir::{
    Catalog, CellValue, ColumnName, Counterexample, Date, Decimal, Numeric, NumericParseError,
    OutputColumn, OutputSchema, Row, SqlType, TableInstance, Timestamp, Witness,
};
use z3::ast::{Ast, Bool, Int, Real};
use z3::{AstKind, Model};

use crate::domain::DecimalRefinement;
use crate::engine::Encoded;
use crate::error::{Result, SolverError};
use crate::sym::{NumericKind, SymInt, SymNumericVal, SymRow, SymTable, SymVal, lookup_table};
use crate::text_domain::{SyntheticLabels, TextDecoder, TextDomain};

#[derive(Debug)]
pub(crate) enum ViolationReading {
    Found { counterexample: Counterexample, witness: Witness },
    NeedsRefinement(DecimalRefinement),
}

pub(crate) struct Extractor<'a> {
    model: &'a Model,
    text_decoder: TextDecoder<'a>,
    opaque_labels: SyntheticLabels,
    refinement: Option<DecimalRefinement>,
}

impl<'a> Extractor<'a> {
    pub(crate) fn new(model: &'a Model, text_domain: &'a TextDomain) -> Self {
        Self {
            model,
            text_decoder: text_domain.decoder(),
            opaque_labels: SyntheticLabels::default(),
            refinement: None,
        }
    }

    pub(crate) fn violation(
        mut self,
        catalog: &Catalog,
        output_schema: &OutputSchema,
        encoded: &Encoded,
    ) -> Result<ViolationReading> {
        let mut inputs = BTreeMap::new();
        for (table_name, schema) in &catalog.tables {
            let columns = schema.columns.iter().map(|col| col.name.clone()).collect();
            let sym_table = lookup_table(&encoded.inputs, table_name)?;
            let instance = self.table(sym_table, &table_name.to_string(), columns)?;
            inputs.insert(table_name.clone(), instance);
        }
        let output_columns = output_schema.columns.iter().map(|col| col.name.clone());
        let output = self.table(&encoded.output, "output", output_columns.collect())?;
        let mut parameters = BTreeMap::new();
        for (&position, value) in &encoded.parameters {
            parameters.insert(position, self.cell(value, &format!("${position}"))?);
        }
        let counterexample = Counterexample { inputs, parameters, output };
        let witness = self.witness(&encoded.probes)?;
        Ok(match self.refinement {
            Some(refinement) => ViolationReading::NeedsRefinement(refinement),
            None => ViolationReading::Found { counterexample, witness },
        })
    }

    fn witness(&mut self, probes: &[SymTable]) -> Result<Witness> {
        for (probe_idx, probe) in probes.iter().enumerate() {
            if let Some(row) = self.first_present_row(probe, &format!("probe{probe_idx}"))? {
                return Ok(Witness { probe: probe_idx, row });
            }
        }
        Err(SolverError::invariant("model satisfies the law claim but no probe row is present"))
    }

    fn first_present_row(&mut self, sym_table: &SymTable, label: &str) -> Result<Option<Row>> {
        let columns: Vec<ColumnName> =
            sym_table.schema.columns.iter().map(|meta| meta.name.clone()).collect();
        for (row_idx, sym_row) in sym_table.rows.iter().enumerate() {
            let row_label = format!("{label}[{row_idx}]");
            if eval_bool(self.model, &sym_row.present, &format!("{row_label}.present"))? {
                return self.row(sym_row, &columns, &row_label).map(Some);
            }
        }
        Ok(None)
    }

    fn table(
        &mut self,
        sym_table: &SymTable,
        label: &str,
        columns: Vec<ColumnName>,
    ) -> Result<TableInstance> {
        validate_table_schema(&sym_table.schema.columns, &columns, label)?;
        let mut rows = Vec::new();
        for (row_idx, sym_row) in sym_table.rows.iter().enumerate() {
            let row_label = format!("{label}[{row_idx}]");
            if !eval_bool(self.model, &sym_row.present, &format!("{row_label}.present"))? {
                continue;
            }
            rows.push(self.row(sym_row, &columns, &row_label)?);
        }
        Ok(TableInstance { columns, rows })
    }

    fn row(&mut self, sym_row: &SymRow, columns: &[ColumnName], row_label: &str) -> Result<Row> {
        let mut cells = Vec::with_capacity(columns.len());
        for (col_idx, name) in columns.iter().enumerate() {
            let val = sym_row.val(col_idx)?;
            cells.push(self.cell(val, &format!("{row_label}.{name}"))?);
        }
        Ok(Row { cells })
    }

    fn cell(&mut self, val: &SymVal, cell_label: &str) -> Result<CellValue> {
        if eval_bool(self.model, val.is_null(), &format!("{cell_label}.is_null"))? {
            return Ok(CellValue::Null);
        }
        let val_label = format!("{cell_label}.val");
        let read_int = |sym: &SymInt| eval_int(self.model, &sym.val, &val_label);
        let read_timestamp =
            |sym: &SymInt, ty| eval_timestamp(self.model, &sym.val, &val_label, ty);
        Ok(match val {
            SymVal::Int(sym) => CellValue::Int(read_int(sym)?),
            SymVal::Bool(sym) => CellValue::Bool(eval_bool(self.model, &sym.val, &val_label)?),
            SymVal::Text(sym) => CellValue::Text(self.text_decoder.decode(read_int(sym)?)),
            SymVal::Date(sym) => CellValue::Date(eval_date(self.model, &sym.val, &val_label)?),
            SymVal::Timestamp(sym) => {
                CellValue::Timestamp(read_timestamp(sym, SqlType::Timestamp)?)
            }
            SymVal::TimestampTz(sym) => {
                CellValue::TimestampTz(read_timestamp(sym, SqlType::TimestampTz)?)
            }
            SymVal::Numeric(sym) => self.numeric_cell(&sym.val, cell_label)?,
            SymVal::Opaque(sym) => {
                CellValue::Opaque(self.opaque_labels.label(read_int(sym)?, 'v', |_| false))
            }
        })
    }

    fn numeric_cell(&mut self, val: &SymNumericVal, cell_label: &str) -> Result<CellValue> {
        let raw_kind = eval_int(self.model, &val.kind, &format!("{cell_label}.kind"))?;
        let kind = NumericKind::from_code(raw_kind)
            .ok_or(SolverError::NumericKindOutOfDomain { raw: raw_kind })?;
        let value = match kind {
            NumericKind::NegInfinity => Numeric::NegInfinity,
            NumericKind::Infinity => Numeric::Infinity,
            NumericKind::NaN => Numeric::NaN,
            NumericKind::Finite => {
                match eval_decimal(self.model, &val.finite, &format!("{cell_label}.val"))? {
                    DecimalReading::Exact(decimal) => Numeric::Finite(decimal),
                    DecimalReading::NotStorable(refinement) => {
                        return Ok(self.placeholder_pending_refinement(refinement));
                    }
                }
            }
        };
        Ok(CellValue::Numeric(value))
    }

    fn placeholder_pending_refinement(&mut self, refinement: DecimalRefinement) -> CellValue {
        self.refinement = self.refinement.max(Some(refinement));
        CellValue::Null
    }
}

#[derive(Debug, Eq, PartialEq)]
enum DecimalReading {
    Exact(Decimal),
    NotStorable(DecimalRefinement),
}

#[derive(Debug, Eq, PartialEq)]
enum SmtReal {
    Plain(String),
    Fraction { denominator: String },
}

/// The value of an expression that reads no variable.
pub(crate) fn constant_decimal(value: &Real) -> Result<Option<Decimal>> {
    let value = value.simplify();
    if value.kind() == AstKind::Numeral { storable(&value) } else { Ok(None) }
}

/// The value of `ast` in `model` if `PostgreSQL` can store it.
pub(crate) fn model_decimal(model: &Model, ast: &Real) -> Result<Option<Decimal>> {
    storable(&evaluate(model, ast, "divisor")?)
}

fn storable(value: &Real) -> Result<Option<Decimal>> {
    Ok(match read_decimal(value)? {
        DecimalReading::Exact(decimal) => Some(decimal),
        DecimalReading::NotStorable(_) => None,
    })
}

fn eval_decimal(model: &Model, ast: &Real, symbol: &str) -> Result<DecimalReading> {
    read_decimal(&evaluate(model, ast, symbol)?)
}

fn read_decimal(evaluated: &Real) -> Result<DecimalReading> {
    let raw = evaluated.to_string();
    let plain = match parse_smt_real(&raw)? {
        SmtReal::Plain(plain) => plain,
        SmtReal::Fraction { denominator } => {
            let Some(scale) = terminating_scale(&denominator) else {
                return Ok(DecimalReading::NotStorable(DecimalRefinement::Scale));
            };
            let Ok(digits) = usize::try_from(scale) else {
                return Ok(DecimalReading::NotStorable(DecimalRefinement::Scale));
            };
            evaluated.approx(digits).trim_end_matches('.').to_owned()
        }
    };
    read_plain_decimal(&plain, &raw)
}

fn read_plain_decimal(plain: &str, raw: &str) -> Result<DecimalReading> {
    match Decimal::from_plain_str(plain) {
        Ok(decimal) => Ok(DecimalReading::Exact(decimal)),
        Err(NumericParseError::Overflow) => {
            Ok(DecimalReading::NotStorable(overflow_refinement(plain)))
        }
        Err(NumericParseError::InvalidSyntax) => {
            Err(SolverError::RealParseFailed { raw: raw.to_owned() })
        }
    }
}

fn overflow_refinement(plain: &str) -> DecimalRefinement {
    let unsigned = plain.trim_start_matches('-');
    let integer_part = unsigned.split_once('.').map_or(unsigned, |(integer, _)| integer);
    let integer_digits = integer_part.trim_start_matches('0').len();
    if u32::try_from(integer_digits).map_or(true, |digits| digits > MAX_INTEGER_DIGITS) {
        return DecimalRefinement::ScaleAndMagnitude;
    }
    DecimalRefinement::Scale
}

fn parse_smt_real(raw: &str) -> Result<SmtReal> {
    let parse_failed = || SolverError::RealParseFailed { raw: raw.to_owned() };
    let trimmed = raw.trim();
    let (sign, magnitude) = match smt_application(trimmed, "-") {
        Some(operand) => ("-", operand),
        None => ("", trimmed),
    };
    let Some(fraction) = smt_application(magnitude, "/") else {
        let is_plain = !magnitude.is_empty()
            && magnitude.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.');
        return if is_plain {
            Ok(SmtReal::Plain(format!("{sign}{magnitude}")))
        } else {
            Err(parse_failed())
        };
    };
    let (numerator, denominator) = fraction.split_once(' ').ok_or_else(parse_failed)?;
    let (Some(_), Some(denominator)) = (integer_numeral(numerator), integer_numeral(denominator))
    else {
        return Err(parse_failed());
    };
    Ok(SmtReal::Fraction { denominator: denominator.to_owned() })
}

fn smt_application<'a>(text: &'a str, operator: &str) -> Option<&'a str> {
    let body = text.strip_prefix('(')?.strip_suffix(')')?;
    Some(body.strip_prefix(operator)?.strip_prefix(' ')?.trim())
}

fn integer_numeral(text: &str) -> Option<&str> {
    let digits = text.trim().strip_suffix(".0").unwrap_or(text.trim());
    let is_integer = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    is_integer.then_some(digits)
}

// PostgreSQL: numeric stores at most 16383 fractional digits; a reduced fraction has that few
// exactly when its denominator is 2^a * 5^b with max(a, b) <= 16383.
fn terminating_scale(denominator: &str) -> Option<u32> {
    let without_tens = denominator.trim_end_matches('0');
    let tens = u32::try_from(denominator.len() - without_tens.len()).ok()?;
    let (rest, twos) = strip_factor(without_tens, 2);
    let (rest, fives) = strip_factor(&rest, 5);
    let scale = tens.checked_add(twos.max(fives))?;
    (rest == "1" && scale <= MAX_FRACTIONAL_DIGITS).then_some(scale)
}

fn strip_factor(digits: &str, factor: u32) -> (String, u32) {
    let mut rest = digits.to_owned();
    let mut count = 0;
    while count <= MAX_FRACTIONAL_DIGITS {
        let Some(quotient) = divide_exactly(&rest, factor) else {
            break;
        };
        rest = quotient;
        count += 1;
    }
    (rest, count)
}

fn divide_exactly(digits: &str, divisor: u32) -> Option<String> {
    let mut quotient = String::with_capacity(digits.len());
    let mut remainder = 0;
    for digit in digits.chars() {
        let current = remainder * 10 + digit.to_digit(10)?;
        remainder = current % divisor;
        let next = current / divisor;
        if !quotient.is_empty() || next != 0 {
            quotient.push(char::from_digit(next, 10)?);
        }
    }
    if remainder != 0 || quotient.is_empty() {
        return None;
    }
    Some(quotient)
}

fn eval_date(model: &Model, ast: &Int, symbol: &str) -> Result<Date> {
    let raw = eval_int(model, ast, symbol)?;
    let date = i32::try_from(raw).ok().and_then(Date::from_days);
    date.ok_or_else(|| out_of_domain(symbol, SqlType::Date, raw))
}

fn eval_timestamp(model: &Model, ast: &Int, symbol: &str, ty: SqlType) -> Result<Timestamp> {
    let raw = eval_int(model, ast, symbol)?;
    let timestamp = i64::try_from(raw).ok().and_then(Timestamp::from_micros);
    timestamp.ok_or_else(|| out_of_domain(symbol, ty, raw))
}

fn out_of_domain(symbol: &str, ty: SqlType, raw: i128) -> SolverError {
    SolverError::ValueOutOfDomain { symbol: symbol.to_owned(), ty, raw }
}

fn validate_table_schema(
    schema: &[OutputColumn],
    expected: &[ColumnName],
    label: &str,
) -> Result<()> {
    if schema.len() != expected.len() {
        return Err(SolverError::invariant(format!(
            "table `{label}` schema length {} does not match expected {}",
            schema.len(),
            expected.len()
        )));
    }
    for (meta, name) in schema.iter().zip(expected) {
        if meta.name != *name {
            return Err(SolverError::invariant(format!(
                "table `{label}` expected column `{name}`, found `{}`",
                meta.name
            )));
        }
    }
    Ok(())
}

fn evaluate<T: Ast>(model: &Model, ast: &T, symbol: &str) -> Result<T> {
    model.eval(ast, true).ok_or_else(|| evaluation_failed(symbol))
}

fn evaluation_failed(symbol: &str) -> SolverError {
    SolverError::ModelEvaluationFailed { symbol: symbol.to_owned() }
}

fn eval_bool(model: &Model, ast: &Bool, symbol: &str) -> Result<bool> {
    evaluate(model, ast, symbol)?.as_bool().ok_or_else(|| evaluation_failed(symbol))
}

fn eval_int(model: &Model, ast: &Int, symbol: &str) -> Result<i128> {
    let evaluated = evaluate(model, ast, symbol)?;
    parse_smt_int(&evaluated.to_string())
}

fn parse_smt_int(raw: &str) -> Result<i128> {
    let parse_failed = || SolverError::IntegerParseFailed { raw: raw.to_owned() };
    let trimmed = raw.trim();
    let signed = match trimmed.strip_prefix("(- ").and_then(|rest| rest.strip_suffix(')')) {
        Some(magnitude) => format!("-{}", magnitude.trim()),
        None => trimmed.to_owned(),
    };
    let digits = signed.strip_prefix('-').unwrap_or(&signed);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(parse_failed());
    }
    signed.parse().map_err(|_| parse_failed())
}

#[cfg(test)]
mod tests;
