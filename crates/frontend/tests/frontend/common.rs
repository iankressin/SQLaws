use std::fmt::Write as _;

use sqlws_frontend::{
    FrontendError, LoweredQuery, SchemaSpec, TextSpan, parse_and_lower_sql, parse_schema_toml,
};
use sqlws_ir::{
    ColumnDef, ColumnName, ColumnRef, IrError, OutputColumn, RelationName, RelationalExpression,
    SqlType, TableName, TableQualifier,
};

/// Parses a test schema: TOML in which a line `[schema.]table(column type [not null], ...)`
/// stands for one `[[tables]]` entry. Names are verbatim, types have no spaces, and a column is
/// nullable unless it says `not null`.
pub(crate) fn parse_schema(schema: &str) -> SchemaSpec {
    let toml = schema_toml(schema);
    parse_schema_toml(&toml).unwrap_or_else(|err| panic!("schema should parse, got {err:?}"))
}

/// Expands the table lines of a [`parse_schema`] test schema into TOML.
pub(crate) fn schema_toml(schema: &str) -> String {
    schema.lines().map(|line| table_entry(line.trim()) + "\n").collect()
}

fn table_entry(line: &str) -> String {
    let is_name = |name: &str| name.chars().all(|c| c.is_ascii_alphanumeric() || "_.".contains(c));
    let Some((name, columns)) = line.strip_suffix(')').and_then(|line| line.split_once('(')) else {
        return line.to_owned();
    };
    if name.is_empty() || !is_name(name) {
        return line.to_owned();
    }
    let name = match name.rsplit_once('.') {
        Some((schema, table)) => format!("schema = \"{schema}\"\nname = \"{table}\""),
        None => format!("name = \"{name}\""),
    };
    let columns: Vec<String> = columns.split(", ").map(column_entry).collect();
    format!("[[tables]]\n{name}\ncolumns = [{}]", columns.join(", "))
}

fn column_entry(column: &str) -> String {
    let (name, ty) = column.split_once(' ').unwrap_or_else(|| panic!("`{column}` needs a type"));
    match ty.strip_suffix(" not null") {
        Some(ty) => format!("{{ name = \"{name}\", type = \"{ty}\", nullable = false }}"),
        None => format!("{{ name = \"{name}\", type = \"{ty}\" }}"),
    }
}

/// Renders output columns in the column syntax of [`parse_schema`].
pub(crate) fn columns(columns: &[OutputColumn]) -> String {
    let column = |column: &OutputColumn| {
        let ty = column.ty.sql.to_string().to_lowercase();
        let not_null = if column.nullable { "" } else { " not null" };
        format!("{} {ty}{not_null}", column.name)
    };
    columns.iter().map(column).collect::<Vec<_>>().join(", ")
}

/// Splits every non-blank line of a text table, other than `## heading` lines, into its `N` cells,
/// separated by ` | `. A table with headings must start with one and have rows under each.
pub(crate) fn rows<const N: usize>(table: &str) -> Vec<[&str; N]> {
    let lines: Vec<&str> = table.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let is_heading = |line: &&str| line.starts_with("## ");
    let sectioned = lines.iter().any(is_heading);
    let starts_with_heading = lines.first().is_some_and(is_heading);
    assert!(!sectioned || starts_with_heading, "text before the first `## heading` in {table:?}");
    for (index, heading) in lines.iter().enumerate().filter(|&(_, line)| is_heading(line)) {
        let has_rows = lines.get(index + 1).is_some_and(|next| !is_heading(next));
        assert!(has_rows, "no rows under `{heading}`");
    }
    let rows: Vec<[&str; N]> = lines
        .into_iter()
        .filter(|line| !is_heading(line))
        .map(|line| {
            let cells: Vec<&str> = line.split(" | ").collect();
            cells.try_into().unwrap_or_else(|cells| panic!("expected {N} cells, got {cells:?}"))
        })
        .collect();
    assert!(!rows.is_empty(), "expected at least one row in {table:?}");
    rows
}

/// Groups every `N` consecutive non-blank lines of `text`, trimmed, into one case.
pub(crate) fn cases<const N: usize>(text: &str) -> Vec<[&str; N]> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let complete = !lines.is_empty() && lines.len().is_multiple_of(N);
    assert!(complete, "expected cases of {N} lines, got {} lines", lines.len());
    lines.chunks(N).map(|case| case.try_into().expect("a case of N lines")).collect()
}

/// Splits `table`, which must start with a `## heading` line, into the heading and the rows of
/// each of its sections.
pub(crate) fn split_sections(table: &str) -> Vec<(&str, &str)> {
    let mut sections = table.split("\n## ");
    let preamble = sections.next().unwrap_or_default();
    assert!(preamble.trim().is_empty(), "text before the first `## heading`: {preamble:?}");
    let sections: Vec<(&str, &str)> =
        sections.map(|section| section.split_once('\n').unwrap_or((section, ""))).collect();
    assert!(!sections.is_empty(), "expected `## heading` sections in {table:?}");
    sections
}

/// Joins every `=> ` line indented by two spaces onto the line above it as one more ` | ` cell,
/// so that a long [`rows`] row can wrap.
pub(crate) fn join_wrapped_cells(table: &str) -> String {
    table.replace("\n  => ", " | ")
}

/// Asserts an inline plan report: every query, on one or more unindented lines, is followed by
/// its indented plan and the `columns:` line of its output columns. Lines starting with `## ` are
/// headings.
pub(crate) fn assert_plan_report(schema: &str, report: &str) {
    let mut entries: Vec<String> = Vec::new();
    let mut previous_indented = true;
    for line in report.lines().filter(|line| !line.is_empty() && !line.starts_with("## ")) {
        let indented = line.starts_with(' ');
        if previous_indented && !indented {
            entries.push(String::new());
        }
        let entry = entries.last_mut().expect("a plan report starts with a query");
        writeln!(entry, "{line}").expect("writing to a String succeeds");
        previous_indented = indented;
    }
    assert!(!entries.is_empty(), "a plan report lists at least one query");
    for entry in entries {
        let query: Vec<&str> = entry.lines().take_while(|line| !line.starts_with(' ')).collect();
        let sql = query.join("\n");
        let lowered = lower_ok(schema, &sql);
        let plan = lowered.plan.to_string().replace('\n', "\n  ");
        let columns = columns(&lowered.output_schema.columns);
        assert_eq!(format!("{sql}\n  {plan}\n  columns: {columns}\n"), entry);
    }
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

pub(crate) fn where_predicate(schema_toml: &str, select_from: &str, condition: &str) -> String {
    let plan = lower_ok(schema_toml, &format!("{select_from} WHERE {condition}")).plan;
    let predicate = plan.nodes().into_iter().find_map(|node| {
        let RelationalExpression::Filter { predicate, .. } = node else { return None };
        Some(predicate)
    });
    predicate.unwrap_or_else(|| panic!("expected a Filter in {plan}")).to_string()
}

/// Asserts every `condition | predicate` row of `table` on `{select_from} WHERE {condition}`.
pub(crate) fn assert_where_rows(schema_toml: &str, select_from: &str, table: &str) {
    for [condition, expected] in rows(table) {
        let predicate = where_predicate(schema_toml, select_from, condition);
        assert_eq!(predicate, expected, "`{condition}`");
    }
}

/// Asserts that lowering `sql` gives `outcome`: `unsupported` (a spanned unsupported construct),
/// `unknown column` or `ambiguous column` (a spanned IR error), `rejected` (any error), or else the
/// output columns of the lowered query.
pub(crate) fn assert_outcome(schema_toml: &str, sql: &str, outcome: &str) {
    let err = match (lower(schema_toml, sql), outcome) {
        (Ok(_), "rejected" | "unsupported" | "unknown column" | "ambiguous column") => {
            panic!("`{sql}` should be {outcome}, but it lowered")
        }
        (Ok(lowered), expected_columns) => {
            assert_eq!(columns(&lowered.output_schema.columns), expected_columns, "`{sql}`");
            return;
        }
        (Err(_), "rejected") => return,
        (Err(err), _) => err,
    };
    let is_expected_error = match outcome {
        "unsupported" => matches!(err, FrontendError::UnsupportedConstruct { .. }),
        "unknown column" => matches!(ir_source(&err), IrError::UnknownColumn(_)),
        "ambiguous column" => matches!(ir_source(&err), IrError::AmbiguousColumn(_)),
        expected_columns => panic!("`{sql}` should lower to `{expected_columns}`, got {err:?}"),
    };
    assert!(is_expected_error, "`{sql}` should be {outcome}, got {err:?}");
    span_text(sql, &err);
}

/// Asserts every `sql | outcome` row of `table` with [`assert_outcome`].
pub(crate) fn assert_outcomes(schema_toml: &str, table: &str) {
    for [sql, outcome] in rows(table) {
        assert_outcome(schema_toml, sql, outcome);
    }
}

/// Asserts that lowering `{select}{sql}` for every `sql | spanned | message` row of `table` fails
/// with an error that `is_kind` accepts, displayed as `message` and spanning `spanned`.
pub(crate) fn assert_error_rows(
    schema_toml: &str,
    select: &str,
    table: &str,
    is_kind: fn(&FrontendError) -> bool,
) {
    for [row, spanned, message] in rows(table) {
        let sql = format!("{select}{row}");
        let err = lower_err(schema_toml, &sql);
        assert!(is_kind(&err), "`{sql}`: {err:?}");
        assert_eq!(err.to_string(), message, "`{sql}`");
        assert_eq!(span_text(&sql, &err), spanned, "`{sql}`");
    }
}

pub(crate) type ColumnSummary<'a> = (&'a str, SqlType, bool);

pub(crate) fn col(name: &str, ty: SqlType, nullable: bool) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty: ty.into(), nullable }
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

/// Asserts that lowering `sql` failed with the IR error `expected`, spanning `spanned`.
pub(crate) fn assert_ir_error(sql: &str, err: &FrontendError, expected: &IrError, spanned: &str) {
    assert_eq!(ir_source(err), expected, "`{sql}`");
    assert_eq!(span_text(sql, err), spanned, "`{sql}`");
}

/// Asserts every `sql | construct | spanned` row of `table` with [`assert_unsupported`].
pub(crate) fn assert_unsupported_rows(schema_toml: &str, table: &str) {
    for [sql, construct, spanned] in rows(table) {
        assert_unsupported(sql, &lower_err(schema_toml, sql), construct, spanned);
    }
}

fn table_qualifier(qualifier: &str) -> TableQualifier {
    match qualifier.split_once('.') {
        Some((schema, table)) => TableName::qualified(schema, table).qualifier(),
        None => TableQualifier::unqualified(RelationName::new(qualifier)),
    }
}

/// Builds the IR error that `description` names: `unknown table`, `unknown column`, `ambiguous
/// table`, `ambiguous column`, `duplicate column` or `duplicate scope`, then a dotted name.
pub(crate) fn described_ir_error(description: &str) -> IrError {
    let (kind, name) = description.rsplit_once(' ').expect("an IR error kind and a name");
    match kind {
        "unknown table" => IrError::UnknownTable(table_qualifier(name)),
        "unknown column" => {
            let (table, column) = name.rsplit_once('.').expect("a qualified column reference");
            let column = ColumnRef::qualified(table_qualifier(table), ColumnName::new(column));
            IrError::UnknownColumn(column)
        }
        "ambiguous table" => IrError::AmbiguousTable(RelationName::new(name)),
        "ambiguous column" => IrError::AmbiguousColumn(ColumnName::new(name)),
        "duplicate column" => IrError::DuplicateColumnName(ColumnName::new(name)),
        "duplicate scope" => IrError::DuplicateTableScope(table_qualifier(name)),
        other => panic!("unknown IR error kind `{other}`"),
    }
}

/// Asserts that lowering the `sql` of every `sql | error | spanned` row fails with the
/// [`described_ir_error`] `error`, spanning `spanned`.
pub(crate) fn assert_ir_error_rows(schema_toml: &str, table: &str) {
    for [sql, error, spanned] in rows(table) {
        assert_ir_error(sql, &lower_err(schema_toml, sql), &described_ir_error(error), spanned);
    }
}
