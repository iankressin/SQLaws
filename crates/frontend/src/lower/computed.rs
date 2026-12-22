use sqlparser::ast::{BinaryOperator, Expr, Function, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::temporal::MICROS_PER_DAY;
use sqlws_ir::{ScalarExpression, SqlType};

use super::analyze::sql_type;
use super::cast::ConstantOperand;
use super::cast_type::CastTarget;
use super::compare::{Operand, comparison_bound, typed_null};
use super::expr::ExprCx;
use super::functions::TimeFunction;
use super::interval::{IntervalConstant, is_null};
use super::operators::ComparisonOp;
use super::parse::single_quoted;
use super::preimage::Preimage;
use super::rewrite::unwrap_nested;
use super::temporal::{TemporalType, TemporalValue, conversion_steps};
use super::{Lowerer, Result};
use crate::dialects::Extension;
use crate::error::FrontendError;
use crate::temporal::{
    Grid, Interval, IntervalError, SessionSettings, Step, TemporalError, TimeUnit, ZoneRules,
};

/// A date/time value that `steps` compute from `source` alone.
#[derive(Clone, Debug)]
pub(super) struct ComputedTime {
    source: ScalarExpression,
    source_type: TemporalType,
    steps: Vec<Step>,
    pub(super) ty: TemporalType,
    construct: String,
    span: Span,
}

#[derive(Clone, Debug)]
enum Moment {
    Null(TemporalType),
    Constant(TemporalValue),
    Computed(ComputedTime),
}

/// The next part of a computation: the type it gives and the steps that compute it.
#[derive(Clone, Debug)]
struct Stage {
    ty: TemporalType,
    steps: Vec<Step>,
    construct: String,
}

/// A `date_bin` argument. A string takes its type from the other argument.
enum BinArgument<'e> {
    Untyped { text: &'e str, span: Span },
    Moment(Moment),
}

impl Moment {
    const fn ty(&self) -> TemporalType {
        match self {
            Self::Null(ty) => *ty,
            Self::Constant(value) => value.ty(),
            Self::Computed(computed) => computed.ty,
        }
    }

    fn into_operand(self) -> Operand {
        match self {
            Self::Null(ty) => Operand::typed(typed_null(ty)),
            Self::Constant(value) => Operand::typed(value.expr()),
            Self::Computed(computed) => Operand::Computed(Box::new(computed)),
        }
    }
}

impl Lowerer<'_> {
    /// Lowers date/time arithmetic, `date_trunc`, `date_bin` and casts of a date/time value that
    /// changes from row to row. Any other expression gives `None`.
    pub(super) fn lower_computed_time(
        &self,
        expr: &Expr,
        cx: &mut ExprCx<'_>,
    ) -> Result<Option<Operand>> {
        if !self.dialect.supports(Extension::Intervals) {
            return Ok(None);
        }
        Ok(self.moment(unwrap_nested(expr), cx)?.map(Moment::into_operand))
    }

    /// Compares `computed` with a constant by finding the source values that satisfy the
    /// comparison, so that only the source column is left in the predicate.
    pub(super) fn compare_computed(
        &self,
        op: ComparisonOp,
        computed: &ComputedTime,
        other: Operand,
        span: Span,
    ) -> Result<ScalarExpression> {
        let ScalarExpression::Literal(literal) =
            self.resolve_operand(other, Some(computed.ty.sql_type()))?
        else {
            return Err(self.uncompared(computed));
        };
        if literal.is_null() && literal.sql_type().is_none_or(is_temporal) {
            return Ok(op.apply(computed.source.clone(), typed_null(computed.source_type)));
        }
        let Some(value) = TemporalValue::from_literal(&literal) else {
            let construct = format!("{} compared with {literal}", computed.construct);
            return Err(self.unsupported(construct, span));
        };
        computed
            .satisfying(op, value, self.session)
            .map_err(|source| self.temporal_error(source, span))
    }

    pub(super) fn uncompared(&self, computed: &ComputedTime) -> FrontendError {
        let construct = format!("{} outside a comparison with a constant", computed.construct);
        self.unsupported(construct, computed.span)
    }

    fn moment(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<Option<Moment>> {
        if let Expr::BinaryOp { left, op, right } = expr {
            let is_minus = *op == BinaryOperator::Minus;
            if !is_minus && *op != BinaryOperator::Plus {
                return Ok(None);
            }
            return self.shifted(is_minus, [left, right], expr.span(), cx);
        }
        if let Expr::Function(func) = expr {
            return match self.time_function(func) {
                Some(TimeFunction::DateTrunc) => self.truncated(func, cx).map(Some),
                Some(TimeFunction::DateBin) => self.binned(func, cx).map(Some),
                Some(TimeFunction::MakeInterval) | None => Ok(None),
            };
        }
        self.converted_column(expr, cx)
    }

    /// Lowers an operand that must have a date/time type.
    fn moment_operand(&self, expr: &Expr, construct: &str, cx: &mut ExprCx<'_>) -> Result<Moment> {
        let expr = unwrap_nested(expr);
        if let Some(moment) = self.moment(expr, cx)? {
            return Ok(moment);
        }
        let span = expr.span();
        let source = self.lower_expr(expr, cx)?;
        let grouped = self.grouped_scope(cx, span)?;
        let ty = sql_type(grouped.as_ref().unwrap_or(cx.scope), &source);
        let Some(ty) = ty.and_then(TemporalType::from_sql_type) else {
            let construct = format!("{construct} on a value that is not a date or timestamp");
            return Err(self.unsupported(construct, span));
        };
        if let ScalarExpression::Literal(literal) = &source {
            let value = TemporalValue::from_literal(literal);
            return Ok(value.map_or(Moment::Null(ty), Moment::Constant));
        }
        let construct = construct.to_owned();
        let computed =
            ComputedTime { source, source_type: ty, steps: Vec::new(), ty, construct, span };
        Ok(Moment::Computed(computed))
    }

    fn advance(&self, moment: Moment, stage: Stage, span: Span) -> Result<Moment> {
        let Stage { ty, steps, construct } = stage;
        Ok(match moment {
            Moment::Null(_) => Moment::Null(ty),
            Moment::Constant(value) => Moment::Constant(
                value.through(&steps, ty).map_err(|source| self.temporal_error(source, span))?,
            ),
            Moment::Computed(mut computed) => {
                computed.steps.extend(steps);
                Moment::Computed(ComputedTime { ty, construct, span, ..computed })
            }
        })
    }

    fn converted(&self, moment: Moment, ty: TemporalType, span: Span) -> Result<Moment> {
        let steps = conversion_steps(moment.ty(), ty, self.session)
            .map_err(|source| self.temporal_error(source, span))?;
        self.advance(
            moment,
            Stage { ty, steps, construct: format!("cast to {}", ty.sql_type()) },
            span,
        )
    }

    // PostgreSQL: `+` takes the interval on either side and `-` only on the right. A string beside
    // an interval is read as an interval too.
    fn shifted(
        &self,
        is_minus: bool,
        [left, right]: [&Expr; 2],
        span: Span,
        cx: &mut ExprCx<'_>,
    ) -> Result<Option<Moment>> {
        let (source, interval) =
            match (self.interval_constant(left)?, self.interval_constant(right)?) {
                (None, None) => return Ok(None),
                (None, Some(interval)) => (unwrap_nested(left), interval),
                (Some(interval), None) if !is_minus => (unwrap_nested(right), interval),
                (Some(_), None) => {
                    return Err(self.unsupported("subtracting a value from an INTERVAL", span));
                }
                (Some(_), Some(_)) => {
                    return Err(self.unsupported("arithmetic between two INTERVAL values", span));
                }
            };
        if let Some((text, text_span)) = single_quoted(source) {
            self.parse_interval(text, None, text_span)?;
        }
        if single_quoted(source).is_some() || is_null(source) {
            return Err(self.unsupported("arithmetic between two INTERVAL values", span));
        }
        let construct = "INTERVAL arithmetic";
        let source = self.moment_operand(source, construct, cx)?;
        let ty = source.ty().max(TemporalType::Timestamp);
        let IntervalConstant::Value(interval) = interval else { return Ok(Some(Moment::Null(ty))) };
        let interval = if is_minus { interval.negated() } else { Some(interval) };
        let steps = interval
            .ok_or_else(|| IntervalError::OutOfRange { input: right.to_string() }.into())
            .and_then(|interval| shift_steps(ty, interval, self.session))
            .map_err(|source| self.temporal_error(source, span))?;
        let source = self.converted(source, ty, span)?;
        self.advance(source, Stage { ty, steps, construct: construct.to_owned() }, span).map(Some)
    }

    // PostgreSQL: date_trunc has no form for dates, so a date becomes a timestamptz, as does a
    // timestamp when the call names a time zone.
    fn truncated(&self, func: &Function, cx: &mut ExprCx<'_>) -> Result<Moment> {
        let (name, span) = ("date_trunc", func.span());
        let (unit, source, zone) = match self.positional_arguments(func, name)?.as_slice() {
            [unit, source] => (*unit, *source, None),
            [unit, source, zone] => (*unit, *source, Some(*zone)),
            _ => return Err(self.unsupported("date_trunc without a unit and a source", span)),
        };
        let unit = self.time_unit(unit)?;
        let zone = zone.map(|zone| self.zone_argument(zone)).transpose()?;
        self.reject_untyped_source(source, name)?;
        let source = self.moment_operand(source, name, cx)?;
        if zone.is_none() && source.ty() == TemporalType::Timestamp {
            let steps = vec![Step::Floor(unit.grid()), Step::CheckRange];
            let stage = Stage { ty: source.ty(), steps, construct: name.to_owned() };
            return self.advance(source, stage, span);
        }
        let zone = zone.map_or_else(|| self.session.zone_rules(), Ok);
        let zone = zone.map_err(|source| self.temporal_error(source, span))?;
        let ty = TemporalType::TimestampTz;
        let source = self.converted(source, ty, span)?;
        let steps = trunc_steps(unit, zone);
        self.advance(source, Stage { ty, steps, construct: name.to_owned() }, span)
    }

    fn reject_untyped_source(&self, source: &Expr, name: &str) -> Result<()> {
        let source = unwrap_nested(source);
        if single_quoted(source).is_none() && !is_null(source) {
            return Ok(());
        }
        Err(self.unsupported(format!("{name} on an untyped literal"), source.span()))
    }

    fn time_unit(&self, unit: &Expr) -> Result<TimeUnit> {
        let known = single_quoted(unwrap_nested(unit)).and_then(|(name, _)| TimeUnit::named(name));
        known.ok_or_else(|| self.unsupported(format!("date_trunc to the unit {unit}"), unit.span()))
    }

    fn zone_argument(&self, zone: &Expr) -> Result<ZoneRules> {
        let Some((name, span)) = single_quoted(unwrap_nested(zone)) else {
            let construct = "date_trunc with a time zone that is not a string literal";
            return Err(self.unsupported(construct, zone.span()));
        };
        ZoneRules::from_argument(name).ok_or_else(|| {
            self.temporal_error(TemporalError::NamedTimeZone { zone: name.to_owned() }, span)
        })
    }

    fn binned(&self, func: &Function, cx: &mut ExprCx<'_>) -> Result<Moment> {
        let (name, span) = ("date_bin", func.span());
        let arguments = self.positional_arguments(func, name)?;
        let [stride, source, origin] = arguments.as_slice() else {
            let construct = "date_bin without a stride, a source and an origin";
            return Err(self.unsupported(construct, span));
        };
        let interval = match single_quoted(unwrap_nested(stride)) {
            Some((text, span)) => Some(self.parse_interval(text, None, span)?),
            None => self.interval_constant(stride)?,
        };
        let Some(interval) = interval else {
            return Err(self.unsupported("date_bin with a stride that is not constant", span));
        };
        let [source, origin] = [self.bin_argument(source, cx)?, self.bin_argument(origin, cx)?];
        let ty = self.bin_type(&source, &origin, span)?;
        let source = self.resolve_bin_argument(source, ty, span)?;
        let origin = self.resolve_bin_argument(origin, ty, span)?;
        let origin = match origin {
            Moment::Null(_) => return Ok(Moment::Null(ty)),
            Moment::Constant(origin) => origin,
            Moment::Computed(_) => {
                return Err(self.unsupported("date_bin with an origin that is not constant", span));
            }
        };
        let IntervalConstant::Value(interval) = interval else { return Ok(Moment::Null(ty)) };
        let grid = bin_grid(interval, origin, stride)
            .map_err(|source| self.interval_error(source, span))?;
        let steps = vec![Step::Floor(grid), Step::CheckRange];
        self.advance(source, Stage { ty, steps, construct: name.to_owned() }, span)
    }

    fn bin_argument<'e>(&self, expr: &'e Expr, cx: &mut ExprCx<'_>) -> Result<BinArgument<'e>> {
        let expr = unwrap_nested(expr);
        if let Some((text, span)) = single_quoted(expr) {
            return Ok(BinArgument::Untyped { text, span });
        }
        self.moment_operand(expr, "date_bin", cx).map(BinArgument::Moment)
    }

    // PostgreSQL: prefers timestamptz for a string or a date, unless the other argument is a
    // timestamp.
    fn bin_type(
        &self,
        source: &BinArgument<'_>,
        origin: &BinArgument<'_>,
        span: Span,
    ) -> Result<TemporalType> {
        let types: Vec<TemporalType> = [source, origin]
            .into_iter()
            .filter_map(|argument| match argument {
                BinArgument::Untyped { .. } => None,
                BinArgument::Moment(moment) => Some(moment.ty()),
            })
            .collect();
        if types.is_empty() {
            return Err(self.unsupported("date_bin on untyped literals", span));
        }
        let widest = types.into_iter().max();
        Ok(widest.filter(|ty| *ty != TemporalType::Date).unwrap_or(TemporalType::TimestampTz))
    }

    fn resolve_bin_argument(
        &self,
        argument: BinArgument<'_>,
        ty: TemporalType,
        span: Span,
    ) -> Result<Moment> {
        match argument {
            BinArgument::Untyped { text, span } => {
                self.parse_temporal(ty, text, span).map(Moment::Constant)
            }
            BinArgument::Moment(moment) => self.converted(moment, ty, span),
        }
    }

    /// A cast of a date/time column or computed value to another date/time type.
    fn converted_column(&self, expr: &Expr, cx: &mut ExprCx<'_>) -> Result<Option<Moment>> {
        let Some(constant) = self.typed_constant(expr)? else { return Ok(None) };
        let ConstantOperand::Expr(operand) = constant.operand else { return Ok(None) };
        let target = CastTarget::from_data_type(constant.data_type)
            .map_err(|source| self.numeric_error(source, constant.span))?;
        let Some((target, ty)) = target.and_then(|target| Some((target, target.temporal_type()?)))
        else {
            return Ok(None);
        };
        let operand = unwrap_nested(operand);
        let column = self.bind_column(operand, cx.names)?;
        let source = if let Some(column) = &column {
            let declared = cx.scope.resolve(&column.target).ok().map(|source| source.ty.sql);
            let is_converted = declared
                .and_then(TemporalType::from_sql_type)
                .is_some_and(|source| source != ty && target.rounding.is_none());
            if !is_converted {
                return Ok(None);
            }
            self.moment_operand(operand, "cast", cx)?
        } else {
            let Some(moment) = self.moment(operand, cx)? else { return Ok(None) };
            moment
        };
        let construct = match &column {
            Some(column) => format!("cast of column `{}` to {}", column.reference, target.ty),
            None => format!("cast to {}", target.ty),
        };
        self.cast_moment(source, target, Stage { ty, steps: Vec::new(), construct }, constant.span)
            .map(Some)
    }

    fn cast_moment(
        &self,
        source: Moment,
        target: CastTarget,
        stage: Stage,
        span: Span,
    ) -> Result<Moment> {
        let failed = |source| self.temporal_error(source, span);
        let steps = conversion_steps(source.ty(), stage.ty, self.session).map_err(failed)?;
        let construct = stage.construct.clone();
        let converted = self.advance(source, Stage { steps, ..stage }, span)?;
        let Some(precision) = target.rounding else { return Ok(converted) };
        match converted {
            Moment::Null(_) => Ok(converted),
            Moment::Constant(value) => {
                value.round_to_precision(precision).map(Moment::Constant).map_err(failed)
            }
            Moment::Computed(_) => {
                Err(self.unsupported(format!("{construct} with a precision"), span))
            }
        }
    }
}

impl ComputedTime {
    // PostgreSQL: converts the narrower of two date/time types to the wider one to compare them.
    fn satisfying(
        &self,
        op: ComparisonOp,
        value: TemporalValue,
        session: &SessionSettings,
    ) -> Result<ScalarExpression, TemporalError> {
        let mut steps = self.steps.clone();
        let (op, bound) = if self.ty.is_narrower_than(value.ty()) {
            steps.extend(conversion_steps(self.ty, value.ty(), session)?);
            (op, value)
        } else {
            comparison_bound(op, value.place_in(self.ty, session)?)
        };
        Ok(Preimage::of(self.source_type, &steps, op, bound).predicate(&self.source))
    }
}

fn is_temporal(ty: SqlType) -> bool {
    TemporalType::from_sql_type(ty).is_some()
}

// PostgreSQL: adds the months first, then the days, both on the session's wall clock, and then the
// microseconds as elapsed time. A plain timestamp has no zone, so its days last 24 hours.
pub(super) fn shift_steps(
    ty: TemporalType,
    interval: Interval,
    session: &SessionSettings,
) -> Result<Vec<Step>, TemporalError> {
    let zone = (ty == TemporalType::TimestampTz).then(|| session.zone_rules()).transpose()?;
    let on_wall_clock = |step: Step| match &zone {
        None => vec![step, Step::CheckRange],
        Some(zone) => vec![
            Step::InstantToLocal(zone.clone()),
            step,
            Step::LocalToInstant(zone.clone()),
            Step::CheckRange,
        ],
    };
    let mut steps = Vec::new();
    if interval.months != 0 {
        steps.extend(on_wall_clock(Step::AddMonths(interval.months)));
    }
    if interval.days != 0 {
        let micros = i128::from(interval.days) * i128::from(MICROS_PER_DAY);
        steps.extend(on_wall_clock(Step::AddMicros(micros)));
    }
    if interval.micros != 0 {
        steps.extend([Step::AddMicros(i128::from(interval.micros)), Step::CheckRange]);
    }
    Ok(steps)
}

// PostgreSQL: keeps the UTC offset of the instant for units below a day, and looks up the offset of
// the truncated wall-clock time for the others.
pub(super) fn trunc_steps(unit: TimeUnit, zone: ZoneRules) -> Vec<Step> {
    match unit.clock_stride() {
        Some(stride) => vec![Step::FloorInZone { stride, zone }, Step::CheckRange],
        None => vec![
            Step::InstantToLocal(zone.clone()),
            Step::Floor(unit.grid()),
            Step::LocalToInstant(zone),
            Step::CheckRange,
        ],
    }
}

fn bin_grid(
    interval: Interval,
    origin: TemporalValue,
    stride: &Expr,
) -> Result<Grid, IntervalError> {
    let origin = origin.finite_count().ok_or(IntervalError::OriginOutOfRange)?;
    if interval.months != 0 {
        return Err(IntervalError::BinOfMonths);
    }
    let length = i64::from(interval.days)
        .checked_mul(MICROS_PER_DAY)
        .and_then(|days| days.checked_add(interval.micros))
        .ok_or_else(|| IntervalError::OutOfRange { input: stride.to_string() })?;
    if length <= 0 {
        return Err(IntervalError::StrideNotPositive);
    }
    Ok(Grid::Micros { stride: length, origin })
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{Catalog, Literal, RelationalExpression, ScalarExpression, SqlType};

    use crate::lower::operators::ComparisonOp;
    use crate::lower::preimage::holds;
    use crate::lower::temporal::TemporalValue;
    use crate::temporal::{SessionSettings, SessionTimeZone, TemporalError};
    use crate::{FrontendError, parse_and_lower_sql, parse_schema_toml, tsv};

    const ARITHMETIC: &str = include_str!("../temporal/tests/pg16_arithmetic_cases.tsv");
    const SOURCES: [(&str, &str); 3] =
        [("TIMESTAMPTZ '", "instant"), ("TIMESTAMP '", "local_ts"), ("DATE '", "day")];

    fn catalog() -> Catalog {
        let columns = "[{name='instant', type='timestamptz'}, {name='local_ts', type='timestamp'}, \
             {name='day', type='date'}]";
        let schema = parse_schema_toml(&format!("tables = [{{name='t', columns={columns}}}]"));
        schema.expect("valid schema").catalog().clone()
    }

    fn session(name: &str) -> SessionSettings {
        let zone = match name {
            "Utc" => "UTC",
            "NewYork" => "America/New_York",
            "SaoPaulo" => "America/Sao_Paulo",
            "Apia" => "Pacific/Apia",
            "LordHowe" => "Australia/Lord_Howe",
            "Kathmandu" => "Asia/Kathmandu",
            other => panic!("unknown session {other}"),
        };
        let time_zone = SessionTimeZone::from_setting(zone).expect("known zone");
        SessionSettings { time_zone, ..SessionSettings::default() }
    }

    fn lowered(
        sql: &str,
        catalog: &Catalog,
        session: &str,
    ) -> Result<RelationalExpression, FrontendError> {
        parse_and_lower_sql(sql, catalog, &self::session(session)).map(|query| query.plan)
    }

    fn folded(
        expression: &str,
        catalog: &Catalog,
        session: &str,
    ) -> Result<Literal, FrontendError> {
        lowered(&format!("SELECT {expression} AS v FROM t"), catalog, session)
            .map(|plan| projected_literal(plan, expression))
    }

    fn projected_literal(plan: RelationalExpression, expression: &str) -> Literal {
        let RelationalExpression::Project { items, .. } = plan else {
            panic!("expected a projection for {expression}");
        };
        match items.into_iter().map(|item| item.expr).collect::<Vec<_>>().as_slice() {
            [ScalarExpression::Literal(literal)] => literal.clone(),
            other => panic!("expected one literal for {expression}, got {other:?}"),
        }
    }

    fn observed(result: Result<Literal, FrontendError>) -> [String; 2] {
        let literal = match result {
            Ok(literal) => literal,
            Err(FrontendError::InvalidTemporalLiteral {
                source: TemporalError::OutOfRange { .. },
                ..
            }) => return ["-", "range"].map(str::to_owned),
            Err(error) => return ["-".to_owned(), error.to_string()],
        };
        let ty = literal.sql_type().map_or_else(String::new, |ty| ty.to_string().to_lowercase());
        let result = TemporalValue::from_literal(&literal).map(|value| {
            let infinite = if value == value.ty().infinity() { "infinity" } else { "-infinity" };
            value.finite_count().map_or_else(|| infinite.to_owned(), |count| count.to_string())
        });
        [ty, result.unwrap_or_else(|| "null".to_owned())]
    }

    #[test]
    fn constants_fold_to_the_values_postgres_16_gives() {
        let catalog = catalog();
        let rows = tsv::rows(ARITHMETIC, ["session", "expression", "type", "result"]);
        tsv::assert_no_mismatches(&rows, |[session, expression, ty, result]| {
            let observed = observed(folded(expression, &catalog, session));
            (observed != [*ty, *result]).then(|| {
                format!("{session}: {expression}: expected {ty} {result}, got {observed:?}")
            })
        });
    }

    /// Splits `expression` at its first typed literal: the expression over a column of the same
    /// type instead, and the literal.
    fn over_column(expression: &str) -> Option<(String, &str)> {
        let starts = SOURCES.into_iter().filter_map(|(prefix, column)| {
            expression.find(prefix).map(|start| (start, prefix.len(), column))
        });
        let (start, prefix, column) = starts.min_by_key(|(start, ..)| *start)?;
        let (before, literal) = expression.split_at_checked(start)?;
        let end = prefix + literal.get(prefix..)?.find('\'')? + 1;
        let (literal, after) = literal.split_at_checked(end)?;
        Some((format!("{before}{column}{after}"), literal))
    }

    fn predicate(condition: &str, catalog: &Catalog, session: &str) -> ScalarExpression {
        let plan = lowered(&format!("SELECT 1 AS n FROM t WHERE {condition}"), catalog, session);
        let plan = plan.unwrap_or_else(|error| panic!("{session}: {condition}: {error}"));
        let predicate = plan.nodes().into_iter().find_map(|node| {
            let RelationalExpression::Filter { predicate, .. } = node else { return None };
            Some(predicate.clone())
        });
        predicate.unwrap_or_else(|| panic!("no filter for {condition}"))
    }

    fn sql_operator(op: ComparisonOp) -> &'static str {
        match op {
            ComparisonOp::Eq => "=",
            ComparisonOp::Neq => "<>",
            ComparisonOp::Lt => "<",
            ComparisonOp::Lte => "<=",
            ComparisonOp::Gt => ">",
            ComparisonOp::Gte => ">=",
        }
    }

    fn sql_literal(ty: &str, value: TemporalValue) -> String {
        match value {
            TemporalValue::Date(date) => format!("{ty} '{date}'"),
            TemporalValue::Timestamp(timestamp) => format!("{ty} '{timestamp}'"),
            TemporalValue::TimestampTz(instant) => format!("{ty} '{}'", instant.display_utc()),
        }
    }

    /// Compares `computed`, whose source has the value of `literal`, with constants next to
    /// `result`. Returns the number of comparisons.
    fn assert_comparisons(
        [session, computed, literal]: [&str; 3],
        catalog: &Catalog,
        ty: &str,
        result: TemporalValue,
    ) -> usize {
        let source = folded(literal, catalog, session).expect("valid literal");
        let source = TemporalValue::from_literal(&source).expect("date/time literal");
        let count = result.finite_count().expect("finite result");
        let mut checks = 0;
        for nudge in [-1, 0, 1] {
            let Some(bound) = result.ty().finite_value(count + nudge) else { continue };
            for op in [ComparisonOp::Eq, ComparisonOp::Lt, ComparisonOp::Gt] {
                let condition =
                    format!("{computed} {} {}", sql_operator(op), sql_literal(ty, bound));
                let predicate = predicate(&condition, catalog, session);
                assert_eq!(
                    holds(&predicate, source),
                    op.holds(0.cmp(&nudge)),
                    "{session}: {condition} at {literal} lowered to {predicate}"
                );
                checks += 1;
            }
        }
        checks
    }

    #[test]
    fn comparisons_over_a_column_agree_with_the_values_postgres_16_gives() {
        let catalog = catalog();
        let rows = tsv::rows(ARITHMETIC, ["session", "expression", "type", "result"]);
        let mut checks = 0;
        for [session, expression, ty, result] in rows {
            let Some((computed, literal)) = over_column(expression) else { continue };
            if result.parse::<i64>().is_err() {
                continue;
            }
            let result = folded(expression, &catalog, session).expect("folded above");
            let result = TemporalValue::from_literal(&result).expect("date/time result");
            checks += assert_comparisons([session, &computed, literal], &catalog, ty, result);
        }
        assert!(checks > 8_000, "only {checks} checks");
    }

    #[test]
    fn a_null_constant_or_source_makes_the_comparison_null() {
        let catalog = catalog();
        let cases = [
            ("instant + INTERVAL '1 day' = NULL", "instant = NULL::TIMESTAMPTZ"),
            ("date_trunc('day', local_ts) < NULL::date", "local_ts < NULL::TIMESTAMP"),
            ("NULL::timestamptz >= day + INTERVAL '1 day'", "day <= NULL::DATE"),
        ];
        for (condition, expected) in cases {
            assert_eq!(predicate(condition, &catalog, "Utc").to_string(), expected, "{condition}");
        }
        let nulls = [
            ("NULL::date + INTERVAL '1 day'", SqlType::Timestamp),
            ("TIMESTAMPTZ '2026-11-01' + NULL::interval", SqlType::TimestampTz),
            ("DATE '2026-11-01' - make_interval(days => NULL)", SqlType::Timestamp),
            ("date_trunc('day', NULL::date)", SqlType::TimestampTz),
            ("date_bin(NULL::interval, TIMESTAMP '2026-11-01', '2000-01-01')", SqlType::Timestamp),
        ];
        for (expression, ty) in nulls {
            let folded = folded(expression, &catalog, "Utc").expect("a NULL constant");
            assert_eq!(folded, Literal::TypedNull(ty), "{expression}");
        }
    }
}
