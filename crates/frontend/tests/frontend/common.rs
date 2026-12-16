use std::fmt::Write as _;

use sqlws_frontend::{
    FrontendError, LoweredQuery, SchemaSpec, TextSpan, parse_and_lower_sql, parse_schema_toml,
};
use sqlws_ir::{ColumnDef, ColumnName, IrError, OutputColumn, RelationalExpression, SqlType};

pub(crate) fn parse_schema(schema_toml: &str) -> SchemaSpec {
    parse_schema_toml(schema_toml).unwrap_or_else(|err| panic!("schema should parse, got {err:?}"))
}

pub(crate) fn lower(schema_toml: &str, sql: &str) -> Result<LoweredQuery, FrontendError> {
    let schema = parse_schema(schema_toml);
    parse_and_lower_sql(sql, schema.catalog(), schema.session())
}

pub(crate) fn lower_ok(schema_toml: &str, sql: &str) -> LoweredQuery {
    lower(schema_toml, sql).unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"))
}

pub(crate) fn lower_err(schema_toml: &str, sql: &str) -> FrontendError {
    lower(schema_toml, sql).err().unwrap_or_else(|| panic!("`{sql}` should fail lowering"))
}

pub(crate) fn filter_predicate(plan: &RelationalExpression) -> String {
    match plan {
        RelationalExpression::Filter { predicate, .. } => predicate.to_string(),
        RelationalExpression::Project { input, .. }
        | RelationalExpression::Limit { input, .. }
        | RelationalExpression::Distinct { input }
        | RelationalExpression::Aggregate { input, .. }
        | RelationalExpression::Rename { input, .. } => filter_predicate(input),
        RelationalExpression::Scan { .. } | RelationalExpression::Join { .. } => {
            panic!("expected a Filter in {plan}")
        }
    }
}

pub(crate) fn where_predicate(schema_toml: &str, select_from: &str, condition: &str) -> String {
    filter_predicate(&lower_ok(schema_toml, &format!("{select_from} WHERE {condition}")).plan)
}

pub(crate) fn assert_where_predicates(
    schema_toml: &str,
    select_from: &str,
    cases: &[(&str, &str)],
) {
    for (condition, expected) in cases {
        let predicate = where_predicate(schema_toml, select_from, condition);
        assert_eq!(predicate, *expected, "`{condition}`");
    }
}

pub(crate) fn where_report(schema_toml: &str, select_from: &str, conditions: &[&str]) -> String {
    let mut report = String::new();
    for condition in conditions {
        let predicate = where_predicate(schema_toml, select_from, condition);
        writeln!(report, "{condition}\n  => {predicate}").expect("writing to a String succeeds");
    }
    report
}

pub(crate) type ColumnSummary<'a> = (&'a str, SqlType, bool);

pub(crate) fn schema_summary(columns: &[OutputColumn]) -> Vec<ColumnSummary<'_>> {
    columns.iter().map(|col| (col.name.as_str(), col.ty, col.nullable)).collect()
}

pub(crate) fn col(name: &str, ty: SqlType, nullable: bool) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty, nullable, numeric_typmod: None }
}

pub(crate) fn span_slice(source: &str, span: TextSpan) -> &str {
    let range = span.offset..span.offset + span.len;
    source.get(range).unwrap_or_else(|| panic!("span {span:?} is not a slice of `{source}`"))
}

pub(crate) fn span_text<'s>(source: &'s str, err: &FrontendError) -> &'s str {
    let span = err.span().unwrap_or_else(|| panic!("expected a span on {err:?}"));
    assert!(span.len > 0, "expected a non-empty span on {err:?}");
    span_slice(source, span)
}

pub(crate) fn ir_source(err: &FrontendError) -> &IrError {
    let FrontendError::Ir { source, .. } = err else {
        panic!("expected an IR error, got {err:?}");
    };
    source
}

pub(crate) fn assert_unsupported(sql: &str, err: &FrontendError, construct: &str, spanned: &str) {
    let FrontendError::UnsupportedConstruct { construct: actual, .. } = err else {
        panic!("expected UnsupportedConstruct for `{sql}`, got {err:?}");
    };
    assert_eq!(actual, construct, "`{sql}`");
    assert_eq!(err.to_string(), format!("unsupported SQL construct: {construct}"), "`{sql}`");
    assert_eq!(span_text(sql, err), spanned, "`{sql}`");
}
