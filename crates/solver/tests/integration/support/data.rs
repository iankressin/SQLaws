use crate::support::prelude::*;

fn token_cell(token: &str) -> CellValue {
    match token {
        "NULL" => CellValue::Null,
        "true" => CellValue::Bool(true),
        "false" => CellValue::Bool(false),
        _ if token.starts_with('\'') => text_cell(token.trim_matches('\'')),
        "NaN" | "Infinity" | "-Infinity" => numeric_cell(token),
        _ if token.contains('.') => numeric_cell(token),
        _ => CellValue::Int(
            token.parse().unwrap_or_else(|err| panic!("bad integer cell `{token}`: {err}")),
        ),
    }
}

/// Builds a table from space-separated column names and `;`-separated rows of space-separated
/// cells: `NULL`, `true`, `false`, `'text'`, an INT, or a NUMERIC like `1.0`, `NaN`, `-Infinity`.
pub(crate) fn rows(columns: &str, data: &str) -> TableInstance {
    let names: Vec<&str> = columns.split_whitespace().collect();
    let lines = data.split(';').filter(|line| !line.trim().is_empty());
    let rows = lines.map(|line| Row { cells: line.split_whitespace().map(token_cell).collect() });
    table_rows(&names, rows.collect())
}

/// A table named `table` in `public`, or `schema.table` outside it.
pub(crate) fn table_name(name: &str) -> TableName {
    name.split_once('.').map_or_else(
        || TableName::public(name),
        |(schema, table)| TableName::qualified(schema, table),
    )
}

pub(crate) struct Db {
    pub(crate) catalog: Catalog,
    pub(crate) tables: Dataset,
}

/// Tables as `(name, columns as in [`columns`], rows as in [`rows`])`, where `schema.table` names
/// a table outside `public`.
pub(crate) fn db(specs: &[(&str, &str, &str)]) -> Db {
    let mut catalog = Catalog { tables: BTreeMap::new() };
    let mut tables = BTreeMap::new();
    for &(name, ddl, data) in specs {
        let table = table_name(name);
        let columns = columns(ddl);
        let names: Vec<&str> = columns.iter().map(|column| column.name.as_str()).collect();
        tables.insert(table.clone(), rows(&names.join(" "), data));
        catalog.tables.insert(table, TableSchema { columns });
    }
    Db { catalog, tables }
}

impl Db {
    pub(crate) fn emptied(&self) -> Self {
        let tables = normalize_inputs(&self.catalog, &Dataset::new());
        Self { catalog: self.catalog.clone(), tables }
    }

    pub(crate) fn execute(&self, sql: &str) -> Result<TableInstance, OracleError> {
        execute_in_duckdb(sql, &self.catalog, &self.tables)
    }

    pub(crate) fn assert_renders(&self, plan: &RelationalExpression, expected: &str) {
        validate_plan(&self.catalog, plan).expect("unit-test IR plan must be valid");
        assert_eq!(render_sql(plan), expected);
    }

    pub(crate) fn assert_replays(&self, plan: &RelationalExpression, columns: &str, data: &str) {
        self.assert_replays_to(plan, &rows(columns, data));
    }

    pub(crate) fn assert_replays_to(&self, plan: &RelationalExpression, expected: &TableInstance) {
        validate_plan(&self.catalog, plan).expect("unit-test IR plan must be valid");
        let sql = render_sql(plan);
        let actual = execute_in_duckdb(&sql, &self.catalog, &self.tables)
            .unwrap_or_else(|err| panic!("DuckDB failed for rendered SQL `{sql}`: {err:?}"));
        assert_bag_eq(expected, &actual).unwrap_or_else(|err| {
            panic!(
                "rendered SQL bag mismatch:\nsql: {sql}\nexpected: {expected:#?}\nactual: {actual:#?}\nerror: {err:?}"
            )
        });
    }
}
