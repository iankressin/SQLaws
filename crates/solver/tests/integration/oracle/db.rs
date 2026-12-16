use std::collections::{BTreeMap, BTreeSet};

use duckdb::core::LogicalTypeId;
use duckdb::types::Value;
use duckdb::{Config, Connection, Row as DuckDbRow, Statement, params_from_iter};
use sqlws_ir::{
    Catalog, CellValue, ColumnDef, ColumnName, NumericTypmod, OutputSchema, Row, SchemaName,
    SqlType, TableInstance, TableName, TableSchema,
};

use super::error::OracleError;
use super::eval::{NullabilityPolicy, validate_input_tables};
use super::numeric::{
    UNCONSTRAINED_NUMERIC_TYPE, decimal_cell, duckdb_decimal_type_name, duckdb_numeric_scale,
    numeric_value,
};
use super::temporal::{date_cell, date_value, timestamp_cell, timestamp_value};

type TableDdlShape = Vec<(ColumnName, SqlType, Option<NumericTypmod>)>;

#[derive(Clone, Debug, Default)]
pub(crate) struct OutputTypeHints(Vec<Option<SqlType>>);

impl OutputTypeHints {
    pub(crate) fn from_schema(schema: &OutputSchema) -> Self {
        Self(schema.columns.iter().map(|column| Some(column.ty.sql)).collect())
    }

    pub(crate) fn from_instance(instance: &TableInstance) -> Self {
        let first_non_null_type = |index: usize| {
            instance.rows.iter().find_map(|row| row.cells.get(index).and_then(CellValue::sql_type))
        };
        Self((0..instance.columns.len()).map(first_non_null_type).collect())
    }

    fn get(&self, index: usize) -> Option<SqlType> {
        self.0.get(index).copied().flatten()
    }
}

pub(crate) struct DuckDbSession {
    conn: Connection,
    active_shapes: BTreeMap<TableName, TableDdlShape>,
    loaded_rows: BTreeMap<TableName, Vec<Row>>,
}

impl std::fmt::Debug for DuckDbSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DuckDbSession").finish_non_exhaustive()
    }
}

struct PreparedTable<'conn> {
    name: TableName,
    columns: Vec<ColumnDef>,
    delete_stmt: Statement<'conn>,
    insert_stmt: Statement<'conn>,
}

struct StagedTableLoad<'a> {
    table_idx: usize,
    desired_rows: &'a [Row],
    encoded_rows: Vec<Vec<Value>>,
}

impl DuckDbSession {
    pub(crate) fn open() -> Result<Self, OracleError> {
        let config = Config::default()
            .threads(1)?
            .with("preserve_insertion_order", "false")?
            .with("autoload_known_extensions", "false")?
            .with("autoinstall_known_extensions", "false")?;
        let conn = Connection::open_in_memory_with_flags(config)?;
        conn.execute_batch(
            "PRAGMA disable_optimizer; PRAGMA disable_progress_bar; \
             CREATE SCHEMA IF NOT EXISTS \"public\"; SET search_path = 'public';",
        )?;
        pin_utc_time_zone_if_icu_is_loaded(&conn)?;
        Ok(Self { conn, active_shapes: BTreeMap::new(), loaded_rows: BTreeMap::new() })
    }

    pub(crate) fn set_search_path(&mut self, schemas: &[SchemaName]) -> Result<(), OracleError> {
        let list =
            schemas.iter().map(|schema| quote_ident(schema.as_str())).collect::<Vec<_>>().join(",");
        let sql = format!("SET search_path = '{}';", list.replace('\'', "''"));
        self.conn.execute_batch(&sql)?;
        Ok(())
    }

    pub(crate) fn execute_one(
        &mut self,
        sql: &str,
        catalog: &Catalog,
        inputs: &BTreeMap<TableName, TableInstance>,
    ) -> Result<TableInstance, OracleError> {
        self.execute_one_with_hints(sql, catalog, inputs, &OutputTypeHints::default())
    }

    pub(crate) fn execute_one_with_hints(
        &mut self,
        sql: &str,
        catalog: &Catalog,
        inputs: &BTreeMap<TableName, TableInstance>,
        hints: &OutputTypeHints,
    ) -> Result<TableInstance, OracleError> {
        let mut results =
            self.execute_batch_with_hints(sql, catalog, std::slice::from_ref(inputs), hints)?;
        results.pop().ok_or_else(|| {
            OracleError::DuckDb(String::from("single-dataset execution returned no result"))
        })
    }

    pub(crate) fn execute_batch(
        &mut self,
        sql: &str,
        catalog: &Catalog,
        datasets: &[BTreeMap<TableName, TableInstance>],
    ) -> Result<Vec<TableInstance>, OracleError> {
        self.execute_batch_with_hints(sql, catalog, datasets, &OutputTypeHints::default())
    }

    pub(crate) fn execute_batch_with_hints(
        &mut self,
        sql: &str,
        catalog: &Catalog,
        datasets: &[BTreeMap<TableName, TableInstance>],
        hints: &OutputTypeHints,
    ) -> Result<Vec<TableInstance>, OracleError> {
        self.prepare_catalog(catalog)?;
        self.run_prepared_batch(sql, catalog, datasets, hints)
    }

    pub(crate) fn query_current(&mut self, sql: &str) -> Result<TableInstance, OracleError> {
        let mut stmt = self.conn.prepare(sql)?;
        execute_prepared_query(&mut stmt, &OutputTypeHints::default())
    }

    fn prepare_catalog(&mut self, catalog: &Catalog) -> Result<(), OracleError> {
        let desired_shapes = catalog_ddl_shapes(catalog);
        if self.active_shapes == desired_shapes {
            return Ok(());
        }
        let mut to_drop: BTreeSet<TableName> = self.active_shapes.keys().cloned().collect();
        for table_name in desired_shapes.keys() {
            to_drop.insert(table_name.clone());
        }
        self.active_shapes.clear();
        self.loaded_rows.clear();
        if !to_drop.is_empty() {
            let drop_ddl = to_drop
                .iter()
                .map(|table_name| format!("DROP TABLE IF EXISTS {};", quote_table(table_name)))
                .collect::<Vec<_>>()
                .join("\n");
            self.conn.execute_batch(&drop_ddl)?;
        }
        create_catalog_schemas(&self.conn, catalog)?;
        create_catalog_tables(&self.conn, catalog)?;
        for table_name in desired_shapes.keys() {
            self.loaded_rows.insert(table_name.clone(), Vec::new());
        }
        self.active_shapes = desired_shapes;
        Ok(())
    }

    fn run_prepared_batch(
        &mut self,
        sql: &str,
        catalog: &Catalog,
        datasets: &[BTreeMap<TableName, TableInstance>],
        hints: &OutputTypeHints,
    ) -> Result<Vec<TableInstance>, OracleError> {
        let mut tables = prepare_tables(&self.conn, catalog)?;
        let mut query_stmt = self.conn.prepare(sql)?;
        let mut outputs = Vec::with_capacity(datasets.len());
        for dataset in datasets {
            validate_input_tables(catalog, dataset, NullabilityPolicy::AllowNulls)?;
            load_dataset_into_tables(&mut tables, &mut self.loaded_rows, dataset)?;
            outputs.push(execute_prepared_query(&mut query_stmt, hints)?);
        }
        Ok(outputs)
    }
}

pub(crate) fn execute_in_duckdb(
    sql: &str,
    catalog: &Catalog,
    inputs: &BTreeMap<TableName, TableInstance>,
) -> Result<TableInstance, OracleError> {
    DuckDbSession::open()?.execute_one(sql, catalog, inputs)
}

// DuckDB without ICU reads and casts TIMESTAMPTZ in UTC; a loaded ICU uses the session TimeZone,
// which defaults to the host zone and would shift every TIMESTAMP-to-TIMESTAMPTZ conversion.
fn pin_utc_time_zone_if_icu_is_loaded(conn: &Connection) -> Result<(), OracleError> {
    let icu_loaded: bool = conn.query_row(
        "SELECT count(*) > 0 FROM duckdb_extensions() WHERE extension_name = 'icu' AND loaded",
        [],
        |row| row.get(0),
    )?;
    if icu_loaded {
        conn.execute_batch("SET TimeZone = 'UTC'")?;
    }
    Ok(())
}

pub(crate) fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

pub(crate) fn quote_table(table: &TableName) -> String {
    format!("{}.{}", quote_ident(table.schema().as_str()), quote_ident(table.name().as_str()))
}

fn create_catalog_schemas(conn: &Connection, catalog: &Catalog) -> Result<(), OracleError> {
    let schemas: BTreeSet<&SchemaName> = catalog.tables.keys().map(TableName::schema).collect();
    if schemas.is_empty() {
        return Ok(());
    }
    let ddl = schemas
        .into_iter()
        .map(|schema| format!("CREATE SCHEMA IF NOT EXISTS {};", quote_ident(schema.as_str())))
        .collect::<Vec<_>>()
        .join("\n");
    conn.execute_batch(&ddl)?;
    Ok(())
}

fn catalog_ddl_shapes(catalog: &Catalog) -> BTreeMap<TableName, TableDdlShape> {
    catalog
        .tables
        .iter()
        .map(|(name, schema)| {
            let shape = schema
                .columns
                .iter()
                .map(|col| (col.name.clone(), col.ty.sql, col.ty.typmod))
                .collect();
            (name.clone(), shape)
        })
        .collect()
}

fn prepare_tables<'conn>(
    conn: &'conn Connection,
    catalog: &Catalog,
) -> Result<Vec<PreparedTable<'conn>>, OracleError> {
    let mut prepared = Vec::with_capacity(catalog.tables.len());
    for (table_name, schema) in &catalog.tables {
        let delete_sql = format!("DELETE FROM {}", quote_table(table_name));
        let insert_sql = build_insert_sql(table_name, schema);
        prepared.push(PreparedTable {
            name: table_name.clone(),
            columns: schema.columns.clone(),
            delete_stmt: conn.prepare(&delete_sql)?,
            insert_stmt: conn.prepare(&insert_sql)?,
        });
    }
    Ok(prepared)
}

fn load_dataset_into_tables(
    tables: &mut [PreparedTable<'_>],
    loaded_rows: &mut BTreeMap<TableName, Vec<Row>>,
    inputs: &BTreeMap<TableName, TableInstance>,
) -> Result<(), OracleError> {
    let staged = stage_table_loads(tables, loaded_rows, inputs)?;
    for load in staged {
        let Some(table) = tables.get_mut(load.table_idx) else {
            continue;
        };
        let needs_delete =
            loaded_rows.remove(&table.name).is_none_or(|previous| !previous.is_empty());
        if needs_delete {
            table.delete_stmt.execute([])?;
        }
        for params in load.encoded_rows {
            table.insert_stmt.execute(params_from_iter(params))?;
        }
        loaded_rows.insert(table.name.clone(), load.desired_rows.to_vec());
    }
    Ok(())
}

fn stage_table_loads<'a>(
    tables: &[PreparedTable<'_>],
    loaded_rows: &BTreeMap<TableName, Vec<Row>>,
    inputs: &'a BTreeMap<TableName, TableInstance>,
) -> Result<Vec<StagedTableLoad<'a>>, OracleError> {
    let mut staged = Vec::new();
    for (table_idx, table) in tables.iter().enumerate() {
        let desired_rows: &[Row] =
            inputs.get(&table.name).map_or(&[], |instance| instance.rows.as_slice());
        if loaded_rows.get(&table.name).is_some_and(|rows| rows.as_slice() == desired_rows) {
            continue;
        }
        let encoded_rows = desired_rows
            .iter()
            .map(|row| {
                row.cells
                    .iter()
                    .zip(&table.columns)
                    .map(|(cell, column)| cell_to_duckdb_value(cell, column))
                    .collect()
            })
            .collect::<Result<_, _>>()?;
        staged.push(StagedTableLoad { table_idx, desired_rows, encoded_rows });
    }
    Ok(staged)
}

fn create_catalog_tables(conn: &Connection, catalog: &Catalog) -> Result<(), OracleError> {
    if catalog.tables.is_empty() {
        return Ok(());
    }
    let ddl = catalog
        .tables
        .iter()
        .map(|(table_name, schema)| build_unconstrained_create_table_ddl(table_name, schema))
        .collect::<Result<Vec<_>, _>>()?
        .join("\n");
    conn.execute_batch(&ddl)?;
    Ok(())
}

fn build_unconstrained_create_table_ddl(
    table_name: &TableName,
    schema: &TableSchema,
) -> Result<String, OracleError> {
    let columns = schema
        .columns
        .iter()
        .map(|col| Ok(format!("{} {}", quote_ident(col.name.as_str()), column_type_sql(col)?)))
        .collect::<Result<Vec<_>, OracleError>>()?
        .join(", ");
    let quoted_table = quote_table(table_name);
    Ok(format!("CREATE TABLE {quoted_table} ({columns});"))
}

fn column_type_sql(column: &ColumnDef) -> Result<String, OracleError> {
    match column.ty.sql {
        SqlType::Numeric => {
            let scale = duckdb_numeric_scale(column.ty.typmod)?;
            Ok(duckdb_decimal_type_name(u32::from(scale)))
        }
        SqlType::Int
        | SqlType::Bool
        | SqlType::Text
        | SqlType::Date
        | SqlType::Timestamp
        | SqlType::TimestampTz
        | SqlType::Opaque => Ok(sql_type_name(column.ty.sql).to_owned()),
    }
}

fn build_insert_sql(table_name: &TableName, schema: &TableSchema) -> String {
    let column_list = schema
        .columns
        .iter()
        .map(|col| quote_ident(col.name.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = vec!["?"; schema.columns.len()].join(", ");
    let quoted_table = quote_table(table_name);
    format!("INSERT INTO {quoted_table} ({column_list}) VALUES ({placeholders})")
}

fn execute_prepared_query(
    stmt: &mut Statement<'_>,
    hints: &OutputTypeHints,
) -> Result<TableInstance, OracleError> {
    let mut rows = stmt.query([])?;
    let Some(stmt_ref) = rows.as_ref() else {
        return Err(OracleError::DuckDb(String::from(
            "executed query did not expose a statement handle",
        )));
    };
    let columns: Vec<ColumnName> =
        stmt_ref.column_names().into_iter().map(ColumnName::new).collect();
    validate_unique_output_columns(&columns)?;
    let column_types: Vec<LogicalTypeId> =
        (0..columns.len()).map(|idx| stmt_ref.column_logical_type(idx).id()).collect();
    let mut output_rows = Vec::new();
    while let Some(db_row) = rows.next()? {
        output_rows.push(decode_row(db_row, &column_types, hints)?);
    }
    Ok(TableInstance { columns, rows: output_rows })
}

fn validate_unique_output_columns(columns: &[ColumnName]) -> Result<(), OracleError> {
    let mut seen = BTreeSet::new();
    for column in columns {
        if !seen.insert(column) {
            return Err(OracleError::DuckDb(format!(
                "query returned duplicate output column `{column}`"
            )));
        }
    }
    Ok(())
}

fn decode_row(
    db_row: &DuckDbRow<'_>,
    column_types: &[LogicalTypeId],
    hints: &OutputTypeHints,
) -> Result<Row, OracleError> {
    let mut cells = Vec::with_capacity(column_types.len());
    for (index, column_type) in column_types.iter().enumerate() {
        let value: Value = db_row.get(index)?;
        cells.push(value_to_cell(value, *column_type, hints.get(index))?);
    }
    Ok(Row { cells })
}

fn value_to_cell(
    value: Value,
    column_type: LogicalTypeId,
    expected: Option<SqlType>,
) -> Result<CellValue, OracleError> {
    match value {
        Value::Null => Ok(CellValue::Null),
        Value::Boolean(flag) => Ok(CellValue::Bool(flag)),
        Value::TinyInt(number) => Ok(CellValue::Int(i128::from(number))),
        Value::SmallInt(number) => Ok(CellValue::Int(i128::from(number))),
        Value::Int(number) => Ok(CellValue::Int(i128::from(number))),
        Value::BigInt(number) => Ok(CellValue::Int(i128::from(number))),
        Value::HugeInt(number) => Ok(CellValue::Int(number)),
        Value::Text(text) => Ok(text_cell(text, expected)),
        Value::Decimal(decimal) => decimal_cell(decimal, expected),
        Value::Date32(days) => date_cell(days),
        Value::Timestamp(unit, micros) => timestamp_cell(unit, micros, column_type),
        Value::UHugeInt(_)
        | Value::UTinyInt(_)
        | Value::USmallInt(_)
        | Value::UInt(_)
        | Value::UBigInt(_)
        | Value::Float(_)
        | Value::Double(_)
        | Value::Blob(_)
        | Value::Geometry(_)
        | Value::Time64(_, _)
        | Value::Interval { .. }
        | Value::List(_)
        | Value::Enum(_)
        | Value::Struct(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Union(_) => Err(OracleError::UnsupportedDuckDbValue(format!("{value:?}"))),
        _ => Err(OracleError::UnsupportedDuckDbValue(format!(
            "unrecognized DuckDB value: {value:?}"
        ))),
    }
}

fn text_cell(text: String, expected: Option<SqlType>) -> CellValue {
    match expected {
        Some(SqlType::Opaque) => CellValue::Opaque(text),
        Some(
            SqlType::Int
            | SqlType::Bool
            | SqlType::Text
            | SqlType::Date
            | SqlType::Timestamp
            | SqlType::TimestampTz
            | SqlType::Numeric,
        )
        | None => CellValue::Text(text),
    }
}

fn cell_to_duckdb_value(cell: &CellValue, column: &ColumnDef) -> Result<Value, OracleError> {
    let value = match cell {
        CellValue::Null => Some(Value::Null),
        CellValue::Int(number) => Some(Value::HugeInt(*number)),
        CellValue::Bool(flag) => Some(Value::Boolean(*flag)),
        CellValue::Text(text) | CellValue::Opaque(text) => Some(Value::Text(text.clone())),
        CellValue::Date(date) => date_value(*date),
        CellValue::Timestamp(timestamp) | CellValue::TimestampTz(timestamp) => {
            timestamp_value(*timestamp)
        }
        CellValue::Numeric(numeric) => {
            numeric_value(numeric, duckdb_numeric_scale(column.ty.typmod)?)
        }
    };
    value.ok_or_else(|| OracleError::UnrepresentableInDuckDb { value: cell.clone() })
}

pub(crate) fn sql_type_name(ty: SqlType) -> &'static str {
    match ty {
        SqlType::Int => "HUGEINT",
        SqlType::Bool => "BOOLEAN",
        SqlType::Text | SqlType::Opaque => "VARCHAR",
        SqlType::Date => "DATE",
        SqlType::Timestamp => "TIMESTAMP",
        SqlType::TimestampTz => "TIMESTAMPTZ",
        SqlType::Numeric => UNCONSTRAINED_NUMERIC_TYPE,
    }
}
