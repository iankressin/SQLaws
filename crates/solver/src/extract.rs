use std::collections::BTreeMap;

use sqlws_ir::numeric::{MAX_FRACTIONAL_DIGITS, MAX_INTEGER_DIGITS};
use sqlws_ir::{
    Catalog, CellValue, ColumnName, Counterexample, Date, Decimal, Numeric, NumericParseError,
    OutputColumn, OutputSchema, Row, SqlType, TableInstance, Timestamp, Witness,
};
use z3::Model;
use z3::ast::{Bool, Int, Real};

use crate::domain::DecimalRefinement;
use crate::engine::Encoded;
use crate::error::{Result, SolverError};
use crate::sym::{NumericKind, SymInputs, SymNumericVal, SymRow, SymTable, SymVal, lookup_table};
use crate::text_domain::{TextDecoder, TextDomain};

#[derive(Debug)]
pub(crate) enum ViolationReading {
    Found { counterexample: Counterexample, witness: Witness },
    NeedsRefinement(DecimalRefinement),
}

pub(crate) struct Extractor<'a> {
    model: &'a Model,
    text_decoder: TextDecoder<'a>,
    opaque_decoder: OpaqueDecoder,
    refinement: Option<DecimalRefinement>,
}

#[derive(Debug, Default)]
struct OpaqueDecoder {
    labels: BTreeMap<i128, String>,
    next_id: u64,
}

impl OpaqueDecoder {
    fn decode(&mut self, id: i128) -> String {
        if let Some(existing) = self.labels.get(&id) {
            return existing.clone();
        }
        let fresh = format!("v{}", self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.labels.insert(id, fresh.clone());
        fresh
    }
}

impl<'a> Extractor<'a> {
    pub(crate) fn new(model: &'a Model, text_domain: &'a TextDomain) -> Self {
        Self {
            model,
            text_decoder: text_domain.decoder(),
            opaque_decoder: OpaqueDecoder::default(),
            refinement: None,
        }
    }

    pub(crate) fn violation(
        mut self,
        catalog: &Catalog,
        output_schema: &OutputSchema,
        encoded: &Encoded,
    ) -> Result<ViolationReading> {
        let counterexample =
            self.inputs_and_output(catalog, output_schema, &encoded.inputs, &encoded.output)?;
        let witness = self.witness(&encoded.probes)?;
        Ok(match self.refinement {
            Some(refinement) => ViolationReading::NeedsRefinement(refinement),
            None => ViolationReading::Found { counterexample, witness },
        })
    }

    fn inputs_and_output(
        &mut self,
        catalog: &Catalog,
        output_schema: &OutputSchema,
        inputs: &SymInputs,
        output: &SymTable,
    ) -> Result<Counterexample> {
        let mut input_instances = BTreeMap::new();
        for (table_name, schema) in &catalog.tables {
            let columns = schema.columns.iter().map(|col| col.name.clone()).collect();
            let sym_table = lookup_table(inputs, table_name)?;
            let instance = self.table(sym_table, &table_name.to_string(), columns)?;
            input_instances.insert(table_name.clone(), instance);
        }
        let output_columns = output_schema.columns.iter().map(|col| col.name.clone());
        let output = self.table(output, "output", output_columns.collect())?;
        Ok(Counterexample { inputs: input_instances, output })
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
        Ok(match val {
            SymVal::Int(sym_int) => CellValue::Int(eval_int(self.model, &sym_int.val, &val_label)?),
            SymVal::Bool(sym_bool) => {
                CellValue::Bool(eval_bool(self.model, &sym_bool.val, &val_label)?)
            }
            SymVal::Text(sym_text) => {
                let id = eval_int(self.model, &sym_text.val, &val_label)?;
                CellValue::Text(self.text_decoder.decode(id))
            }
            SymVal::Date(sym) => CellValue::Date(eval_date(self.model, &sym.val, &val_label)?),
            SymVal::Timestamp(sym) => CellValue::Timestamp(eval_timestamp(
                self.model,
                &sym.val,
                &val_label,
                SqlType::Timestamp,
            )?),
            SymVal::TimestampTz(sym) => CellValue::TimestampTz(eval_timestamp(
                self.model,
                &sym.val,
                &val_label,
                SqlType::TimestampTz,
            )?),
            SymVal::Numeric(sym) => self.numeric_cell(&sym.val, cell_label)?,
            SymVal::Opaque(sym) => {
                let id = eval_int(self.model, &sym.val, &val_label)?;
                CellValue::Opaque(self.opaque_decoder.decode(id))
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

fn eval_decimal(model: &Model, ast: &Real, symbol: &str) -> Result<DecimalReading> {
    let evaluated = model
        .eval(ast, true)
        .ok_or_else(|| SolverError::ModelEvaluationFailed { symbol: symbol.to_owned() })?;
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

// PostgreSQL numeric stores at most 16383 fractional digits; a reduced fraction has that few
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

fn eval_bool(model: &Model, ast: &Bool, symbol: &str) -> Result<bool> {
    model
        .eval(ast, true)
        .and_then(|evaluated| evaluated.as_bool())
        .ok_or_else(|| SolverError::ModelEvaluationFailed { symbol: symbol.to_owned() })
}

fn eval_int(model: &Model, ast: &Int, symbol: &str) -> Result<i128> {
    let evaluated = model
        .eval(ast, true)
        .ok_or_else(|| SolverError::ModelEvaluationFailed { symbol: symbol.to_owned() })?;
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
mod numeric_tests;

#[cfg(test)]
mod tests {
    use sqlws_ir::{
        CellValue, ColumnName, Date, RelationalExpression, SqlType, TableName, Timestamp,
    };
    use z3::ast::Int;
    use z3::{Config, SatResult, Solver};

    use crate::error::SolverError;
    use crate::sym::{SymInt, SymVal};
    use crate::test_support::{
        assert_invariant_err, civil_date, civil_timestamp, col_meta, date_val, int_val, opaque_val,
        sym_row, sym_table, text_val, timestamp_val, timestamptz_val,
    };
    use crate::text_domain::TextDomain;

    use super::{Extractor, OpaqueDecoder, eval_int, parse_smt_int};

    #[test]
    fn opaque_decoder_mints_stable_labels_in_first_seen_order() {
        let mut decoder = OpaqueDecoder::default();
        assert_eq!(decoder.decode(42), "v0");
        assert_eq!(decoder.decode(-7), "v1");
        assert_eq!(decoder.decode(i128::MAX), "v2");
        assert_eq!(decoder.decode(i128::MIN), "v3");
        assert_eq!(decoder.decode(0), "v4");
        assert_eq!(decoder.decode(-7), "v1");
        assert_eq!(decoder.decode(42), "v0");
        assert_eq!(decoder.labels.len(), 5);
    }

    #[test]
    fn cell_decodes_opaque_ids_separately_from_text_ids() {
        z3::with_z3_config(&Config::new(), || {
            let solver = Solver::new();
            assert_eq!(solver.check(), SatResult::Sat);
            let model = solver.get_model().expect("empty solver must produce a model");
            let plan = RelationalExpression::Scan { table: TableName::public("t"), alias: None };
            let text_domain = TextDomain::from_plan(&plan);
            let mut extractor = Extractor::new(&model, &text_domain);
            let opaque = |label: &str| CellValue::Opaque(String::from(label));
            for (val, expected) in [
                (opaque_val(Some(9)), opaque("v0")),
                (text_val(Some(9)), CellValue::Text(String::from("s0"))),
                (opaque_val(Some(-3)), opaque("v1")),
                (opaque_val(None), CellValue::Null),
                (opaque_val(Some(9)), opaque("v0")),
                (text_val(Some(-3)), CellValue::Text(String::from("s1"))),
                (opaque_val(Some(-3)), opaque("v1")),
            ] {
                assert_eq!(extractor.cell(&val, "t[0].c"), Ok(expected));
            }
        });
    }

    #[test]
    fn table_rejects_rows_that_disagree_with_schema_columns() {
        z3::with_z3_config(&Config::new(), || {
            let solver = Solver::new();
            assert_eq!(solver.check(), SatResult::Sat);
            let model = solver.get_model().expect("empty solver must produce a model");
            let plan = RelationalExpression::Scan { table: TableName::public("t"), alias: None };
            let text_domain = TextDomain::from_plan(&plan);
            let mut extractor = Extractor::new(&model, &text_domain);
            let table = sym_table(
                vec![col_meta(Some("t"), "a", SqlType::Int)],
                vec![sym_row(true, vec![SymVal::null_of_type(SqlType::Int)])],
            );

            assert_invariant_err(&extractor.table(
                &table,
                "t",
                vec![ColumnName::new("a"), ColumnName::new("b")],
            ));
            assert_invariant_err(&extractor.table(&table, "t", vec![ColumnName::new("z")]));

            let matching = extractor
                .table(&table, "t", vec![ColumnName::new("a")])
                .expect("schema-aligned row must extract");
            assert_eq!(matching.rows.len(), 1);
            assert_eq!(matching.rows[0].cells, vec![CellValue::Null]);
        });
    }

    #[test]
    fn table_preserves_duplicate_column_names_positionally() {
        z3::with_z3_config(&Config::new(), || {
            let solver = Solver::new();
            assert_eq!(solver.check(), SatResult::Sat);
            let model = solver.get_model().expect("empty solver must produce a model");
            let plan =
                RelationalExpression::Scan { table: TableName::public("orders"), alias: None };
            let text_domain = TextDomain::from_plan(&plan);
            let mut extractor = Extractor::new(&model, &text_domain);
            let table = sym_table(
                vec![
                    col_meta(Some("orders"), "id", SqlType::Int),
                    col_meta(Some("customers"), "id", SqlType::Int),
                ],
                vec![sym_row(true, vec![int_val(Some(10)), int_val(Some(20))])],
            );

            let columns = vec![ColumnName::new("id"), ColumnName::new("id")];
            let extracted = extractor
                .table(&table, "output", columns.clone())
                .expect("join output with duplicate column names must extract");
            assert_eq!(extracted.columns, columns);
            assert_eq!(extracted.rows.len(), 1);
            assert_eq!(extracted.rows[0].cells, vec![CellValue::Int(10), CellValue::Int(20)]);
        });
    }

    #[test]
    fn parse_smt_int_handles_positive_negative_and_i128_extremes() {
        assert_eq!(parse_smt_int("0"), Ok(0));
        assert_eq!(
            parse_smt_int("123456789012345678901234567890"),
            Ok(123_456_789_012_345_678_901_234_567_890)
        );
        assert_eq!(parse_smt_int("(- 42)"), Ok(-42));
        assert_eq!(
            parse_smt_int("(- 123456789012345678901234567890)"),
            Ok(-123_456_789_012_345_678_901_234_567_890)
        );
        assert_eq!(parse_smt_int("(- 170141183460469231731687303715884105728)"), Ok(i128::MIN));
        assert_eq!(parse_smt_int("170141183460469231731687303715884105727"), Ok(i128::MAX));
        assert_eq!(parse_smt_int("-99"), Ok(-99));
    }

    #[test]
    fn parse_smt_int_rejects_malformed_or_overflowing_inputs() {
        for bad in [
            "",
            "abc",
            "(- )",
            "(- -5)",
            "(-42)",
            "+5",
            "170141183460469231731687303715884105728",
            "(- 170141183460469231731687303715884105729)",
        ] {
            assert_eq!(
                parse_smt_int(bad),
                Err(SolverError::IntegerParseFailed { raw: bad.to_owned() })
            );
        }
    }

    #[test]
    fn eval_int_extracts_values_outside_i64_range_from_z3_model() {
        z3::with_z3_config(&Config::new(), || {
            let big_pos: i128 = i128::from(i64::MAX) + 1_000_000;
            let big_neg: i128 = i128::from(i64::MIN) - 1_000_000;
            let x = Int::new_const("x");
            let y = Int::new_const("y");
            let solver = Solver::new();
            solver.assert(x.eq(Int::from_i128(big_pos)));
            solver.assert(y.eq(Int::from_i128(big_neg)));
            assert_eq!(solver.check(), SatResult::Sat);
            let model = solver.get_model().expect("model must exist");
            assert_eq!(eval_int(&model, &x, "x"), Ok(big_pos));
            assert_eq!(eval_int(&model, &y, "y"), Ok(big_neg));
        });
    }

    fn out_of_domain_values() -> [(SymVal, SqlType, i128); 6] {
        let raw_int = |raw: i128| SymInt::non_null(Int::from_i128(raw));
        let date_above_max = i128::from(i32::MAX) - 1;
        let date_below_neg_infinity = i128::from(i32::MIN) - 1;
        let date_below_min = i128::from(Date::MIN.days()) - 1;
        let timestamp_above_max = i128::from(i64::MAX) - 1;
        let timestamp_below_min = i128::from(Timestamp::MIN.micros()) - 1;
        let timestamp_above_infinity = i128::from(i64::MAX) + 1;
        [
            (SymVal::Date(raw_int(date_above_max)), SqlType::Date, date_above_max),
            (
                SymVal::Date(raw_int(date_below_neg_infinity)),
                SqlType::Date,
                date_below_neg_infinity,
            ),
            (SymVal::Date(raw_int(date_below_min)), SqlType::Date, date_below_min),
            (
                SymVal::Timestamp(raw_int(timestamp_above_max)),
                SqlType::Timestamp,
                timestamp_above_max,
            ),
            (
                SymVal::TimestampTz(raw_int(timestamp_below_min)),
                SqlType::TimestampTz,
                timestamp_below_min,
            ),
            (
                SymVal::TimestampTz(raw_int(timestamp_above_infinity)),
                SqlType::TimestampTz,
                timestamp_above_infinity,
            ),
        ]
    }

    #[test]
    fn cell_decodes_temporal_values_and_rejects_values_outside_their_domain() {
        z3::with_z3_config(&Config::new(), || {
            let solver = Solver::new();
            assert_eq!(solver.check(), SatResult::Sat);
            let model = solver.get_model().expect("empty solver must produce a model");
            let plan = RelationalExpression::Scan { table: TableName::public("t"), alias: None };
            let text_domain = TextDomain::from_plan(&plan);
            let mut extractor = Extractor::new(&model, &text_domain);
            let day = civil_date(2026, 11, 1);
            let noon = civil_timestamp(-4713, 11, 24, 12);
            for (val, expected) in [
                (date_val(Some(day)), CellValue::Date(day)),
                (date_val(Some(Date::NEG_INFINITY)), CellValue::Date(Date::NEG_INFINITY)),
                (date_val(Some(Date::MAX)), CellValue::Date(Date::MAX)),
                (timestamp_val(Some(noon)), CellValue::Timestamp(noon)),
                (timestamp_val(Some(Timestamp::MAX)), CellValue::Timestamp(Timestamp::MAX)),
                (
                    timestamptz_val(Some(Timestamp::INFINITY)),
                    CellValue::TimestampTz(Timestamp::INFINITY),
                ),
                (timestamptz_val(None), CellValue::Null),
            ] {
                assert_eq!(extractor.cell(&val, "t[0].c"), Ok(expected));
            }

            for (val, ty, raw) in out_of_domain_values() {
                let symbol = String::from("t[0].c.val");
                assert_eq!(
                    extractor.cell(&val, "t[0].c"),
                    Err(SolverError::ValueOutOfDomain { symbol, ty, raw })
                );
            }
        });
    }
}
