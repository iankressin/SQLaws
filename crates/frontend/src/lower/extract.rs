use sqlparser::ast::{DateTimeField, Expr};
use sqlparser::tokenizer::Span;
use sqlws_ir::temporal::MICROS_PER_SECOND;
use sqlws_ir::{CellValue, Literal, ScalarExpression, SqlType, TimeField, TimeOp};

use super::computed::{Moment, apply_ops};
use super::expr::ExprCx;
use super::temporal::{TemporalType, TemporalValue, out_of_range};
use super::{Lowerer, Result};
use crate::dialects::Extension;
use crate::temporal::{TimeUnit, clock_ops};

const MICROS_PER_MINUTE: i64 = 60 * MICROS_PER_SECOND;
const MICROS_PER_HOUR: i64 = 60 * MICROS_PER_MINUTE;

impl Lowerer<'_> {
    pub(super) fn lower_extract(
        &self,
        field: &DateTimeField,
        source: &Expr,
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let construct = format!("EXTRACT({field} FROM ...)");
        let known = time_field(field).filter(|_| self.dialect.supports(Extension::Intervals));
        let Some(field) = known else { return Err(self.unsupported(construct, span)) };
        self.reject_untyped_source(source, "EXTRACT")?;
        let source = self.moment_operand(source, "EXTRACT", cx)?;
        // PostgreSQL: a date has no clock fields.
        if source.ty() == TemporalType::Date && is_on_clock(field) {
            return Err(self.unsupported(format!("{construct} on a date"), span));
        }
        self.extracted(field, source, &construct, span)
    }

    /// The `numeric` value of `field`.
    // PostgreSQL: reads every field of a timestamptz except `epoch` on the clock of the session
    // time zone.
    pub(super) fn extracted(
        &self,
        field: TimeField,
        source: Moment,
        construct: &str,
        span: Span,
    ) -> Result<ScalarExpression> {
        let is_zoned = source.ty() == TemporalType::TimestampTz && field != TimeField::Epoch;
        let extract = TimeOp::Extract(field);
        let failed = |source| self.temporal_error(source, span);
        match source {
            Moment::Null(_) => Ok(ScalarExpression::Literal(Literal::TypedNull(SqlType::Numeric))),
            Moment::Constant(value) => {
                let local = if is_zoned {
                    value.cast(TemporalType::Timestamp, self.session).map_err(failed)?
                } else {
                    value
                };
                numeric_literal(&extract, local)
                    .map(ScalarExpression::Literal)
                    .ok_or_else(|| failed(out_of_range(value.ty().sql_type(), construct)))
            }
            Moment::Computed(computed) => {
                let source = self.computed_value(computed)?;
                if !is_zoned {
                    return Ok(apply_ops(source, [extract]));
                }
                let zone = self.session.zone_rules().map_err(failed)?;
                let ops = clock_ops(&zone, clock_stride(field)).ok_or_else(|| {
                    self.unsupported(format!("{construct} {IN_CHANGING_ZONE}"), span)
                })?;
                Ok(apply_ops(source, ops.into_iter().chain([extract])))
            }
        }
    }
}

/// Ends the error for a construct that would need every future change of the UTC offset.
pub(super) const IN_CHANGING_ZONE: &str = "in a time zone with recurring daylight saving time";

// PostgreSQL: reads the field name like a `date_trunc` unit, and knows a few more names.
fn time_field(field: &DateTimeField) -> Option<TimeField> {
    let name = field.to_string().to_ascii_lowercase();
    match name.as_str() {
        "epoch" => Some(TimeField::Epoch),
        "dow" => Some(TimeField::DayOfWeek),
        "isodow" => Some(TimeField::IsoDayOfWeek),
        "doy" => Some(TimeField::DayOfYear),
        _ => match TimeUnit::named(&name)? {
            TimeUnit::Microsecond => Some(TimeField::Microseconds),
            TimeUnit::Millisecond => Some(TimeField::Milliseconds),
            TimeUnit::Second => Some(TimeField::Second),
            TimeUnit::Minute => Some(TimeField::Minute),
            TimeUnit::Hour => Some(TimeField::Hour),
            TimeUnit::Day => Some(TimeField::Day),
            TimeUnit::Month => Some(TimeField::Month),
            TimeUnit::Quarter => Some(TimeField::Quarter),
            TimeUnit::Year => Some(TimeField::Year),
            TimeUnit::Week | TimeUnit::Decade | TimeUnit::Century | TimeUnit::Millennium => None,
        },
    }
}

const fn is_on_clock(field: TimeField) -> bool {
    clock_stride(field).is_some() || matches!(field, TimeField::Hour)
}

/// The time after which a field that does not depend on the hour starts over.
const fn clock_stride(field: TimeField) -> Option<i64> {
    match field {
        TimeField::Second | TimeField::Milliseconds | TimeField::Microseconds => {
            Some(MICROS_PER_MINUTE)
        }
        TimeField::Minute => Some(MICROS_PER_HOUR),
        TimeField::Epoch
        | TimeField::Year
        | TimeField::Quarter
        | TimeField::Month
        | TimeField::Day
        | TimeField::DayOfWeek
        | TimeField::IsoDayOfWeek
        | TimeField::DayOfYear
        | TimeField::Hour => None,
    }
}

fn numeric_literal(extract: &TimeOp, value: TemporalValue) -> Option<Literal> {
    match extract.apply(&CellValue::from(&value.literal()))? {
        CellValue::Numeric(number) => Some(Literal::Numeric(number)),
        CellValue::Null => Some(Literal::TypedNull(SqlType::Numeric)),
        CellValue::Int(_)
        | CellValue::Bool(_)
        | CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::Timestamp(_)
        | CellValue::TimestampTz(_)
        | CellValue::Opaque(_) => None,
    }
}
