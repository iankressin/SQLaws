use std::cmp::Ordering;

use sqlws_ir::{
    BinaryOp, Catalog, CellValue, Literal, Numeric, RelationalExpression, ScalarExpression,
    SqlType, UnaryOp,
};

use crate::lower::extract::IN_CHANGING_ZONE;
use crate::lower::operators::ComparisonOp;
use crate::lower::preimage::holds;
use crate::lower::temporal::TemporalValue;
use crate::temporal::{SessionSettings, SessionTimeZone, TemporalError};
use crate::{FrontendError, parse_and_lower_sql, parse_schema_toml, tsv};

const ARITHMETIC: &str = include_str!("../../temporal/tests/pg16_arithmetic_cases.tsv");
const FIELDS: &str = include_str!("../../temporal/tests/pg16_extract_cases.tsv");
const DIFFERENCES: &str = include_str!("../../temporal/tests/pg16_difference_cases.tsv");
const SESSIONS_WITHOUT_YEARLY_CHANGES: [&str; 4] = ["Utc", "SaoPaulo", "Apia", "Kathmandu"];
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

fn folded(expression: &str, catalog: &Catalog, session: &str) -> Result<Literal, FrontendError> {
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
        (observed != [*ty, *result])
            .then(|| format!("{session}: {expression}: expected {ty} {result}, got {observed:?}"))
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
            let condition = format!("{computed} {} {}", sql_operator(op), sql_literal(ty, bound));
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

fn projected(
    expression: &str,
    catalog: &Catalog,
    session: &str,
) -> Result<ScalarExpression, FrontendError> {
    lowered(&format!("SELECT {expression} AS v FROM t"), catalog, session).map(only_item)
}

fn only_item(plan: RelationalExpression) -> ScalarExpression {
    let RelationalExpression::Project { mut items, .. } = plan else {
        panic!("expected a projection, got {plan}");
    };
    items.remove(0).expr
}

/// The value of date/time operations over one column, or `None` when a result is out of range.
fn value_of(expression: &ScalarExpression, source: &CellValue) -> Option<CellValue> {
    match expression {
        ScalarExpression::Column(_) => Some(source.clone()),
        ScalarExpression::Literal(literal) => Some(literal.into()),
        ScalarExpression::Unary { op: UnaryOp::Time(op), expr } => {
            op.apply(&value_of(expr, source)?)
        }
        other @ (ScalarExpression::Parameter(_)
        | ScalarExpression::Unary { .. }
        | ScalarExpression::Binary { .. }
        | ScalarExpression::Case { .. }) => panic!("unexpected value {other}"),
    }
}

fn depends_on_yearly_changes(result: &Result<ScalarExpression, FrontendError>) -> bool {
    matches!(result, Err(FrontendError::UnsupportedConstruct { construct, .. })
        if construct.ends_with(IN_CHANGING_ZONE))
}

fn is_out_of_range(result: &Result<ScalarExpression, FrontendError>) -> bool {
    matches!(
        result,
        Err(FrontendError::InvalidTemporalLiteral { source: TemporalError::OutOfRange { .. }, .. })
    )
}

/// Checks `computed` over a column with the value of `literal`. Returns whether the session time
/// zone allows the value.
fn assert_value(
    [session, computed, literal]: [&str; 3],
    catalog: &Catalog,
    expected: Option<&CellValue>,
) -> bool {
    let lowered = projected(computed, catalog, session);
    if depends_on_yearly_changes(&lowered) {
        assert!(!SESSIONS_WITHOUT_YEARLY_CHANGES.contains(&session), "{session}: {computed}");
        return false;
    }
    let lowered = lowered.unwrap_or_else(|error| panic!("{session}: {computed}: {error}"));
    let source = folded(literal, catalog, session).expect("valid literal");
    let value = value_of(&lowered, &CellValue::from(&source));
    assert_eq!(value.as_ref(), expected, "{session}: {computed} at {literal}");
    true
}

#[test]
fn values_over_a_column_agree_with_the_values_postgres_16_gives() {
    let catalog = catalog();
    let mut values = 0;
    for [session, expression, _, result] in
        tsv::rows(ARITHMETIC, ["session", "expression", "type", "result"])
    {
        let Some((computed, literal)) = over_column(expression) else { continue };
        let expected = (result != "range").then(|| {
            CellValue::from(&folded(expression, &catalog, session).expect("checked above"))
        });
        if expected.is_none() && is_out_of_range(&projected(&computed, &catalog, session)) {
            continue;
        }
        let row = [session, computed.as_str(), literal];
        values += usize::from(assert_value(row, &catalog, expected.as_ref()));
    }
    assert!(values > 700, "only {values} values");
}

#[test]
fn extracted_fields_agree_with_postgres_16_for_constants_and_columns() {
    let catalog = catalog();
    let mut values = 0;
    for [session, expression, result] in tsv::rows(FIELDS, ["session", "expression", "result"]) {
        let literal = match result {
            "null" => Literal::TypedNull(SqlType::Numeric),
            number => Literal::Numeric(Numeric::parse_output(number).expect("a number")),
        };
        let constant = folded(expression, &catalog, session);
        assert_eq!(constant.ok().as_ref(), Some(&literal), "{session}: {expression}");
        let (computed, source) = over_column(expression).expect("a typed literal");
        let row = [session, computed.as_str(), source];
        values += usize::from(assert_value(row, &catalog, Some(&CellValue::from(&literal))));
    }
    assert!(values > 350, "only {values} values");
}

fn micros(expression: &ScalarExpression, source: &CellValue) -> i128 {
    if let ScalarExpression::Binary { op: BinaryOp::Sub, left, right } = expression {
        return micros(left, source) - micros(right, source);
    }
    let Some(CellValue::Numeric(seconds)) = value_of(expression, source) else {
        panic!("{expression} is not a number of seconds");
    };
    let seconds = seconds.to_string();
    let (whole, fraction) = seconds.split_once('.').unwrap_or((&seconds, ""));
    format!("{whole}{fraction:0<6}").parse().expect("whole microseconds")
}

#[test]
fn differences_order_against_intervals_as_in_postgres_16() {
    let catalog = catalog();
    let mut checks = 0;
    for [session, difference, interval, order] in
        tsv::rows(DIFFERENCES, ["session", "difference", "interval", "order"])
    {
        let (computed, literal) = over_column(difference).expect("a typed literal");
        let source = CellValue::from(&folded(literal, &catalog, session).expect("valid literal"));
        for (left, right) in [(difference, interval), (computed.as_str(), interval)] {
            let lowered = projected(&format!("{left} < {right}"), &catalog, session);
            if depends_on_yearly_changes(&lowered) {
                assert!(!SESSIONS_WITHOUT_YEARLY_CHANGES.contains(&session), "{session}: {left}");
                continue;
            }
            let lowered = lowered.unwrap_or_else(|error| panic!("{session}: {left}: {error}"));
            let ScalarExpression::Binary { op: BinaryOp::Lt, left: elapsed, right: bound } =
                &lowered
            else {
                panic!("expected a comparison, got {lowered}");
            };
            let observed = match micros(elapsed, &source).cmp(&micros(bound, &source)) {
                Ordering::Less => "<",
                Ordering::Equal => "=",
                Ordering::Greater => ">",
            };
            assert_eq!(observed, order, "{session}: {left} against {right}: {lowered}");
            checks += 1;
        }
    }
    assert!(checks > 450, "only {checks} checks");
}
