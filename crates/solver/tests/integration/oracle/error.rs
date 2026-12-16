use sqlws_ir::{CellValue, ColumnName, NumericTypmod, SqlType, TableInstance, TableName};
use sqlws_laws::{Call, LawError};

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub(crate) enum OracleError {
    #[error("duckdb error: {0}")]
    DuckDb(String),
    #[error("unknown input table `{0}`")]
    UnknownInputTable(TableName),
    #[error("column mismatch in table `{table}`: expected {expected:?}, actual {actual:?}")]
    ColumnMismatch { table: TableName, expected: Vec<ColumnName>, actual: Vec<ColumnName> },
    #[error("row shape mismatch in table `{table}` at row {row_index}")]
    RowShapeMismatch { table: TableName, row_index: usize },
    #[error("cell type mismatch in `{table}.{column}`: expected {expected}, actual {actual:?}")]
    CellTypeMismatch { table: TableName, column: ColumnName, expected: SqlType, actual: CellValue },
    #[error("`{table}.{column}` value {value:?} lies outside {typmod} at row {row_index}")]
    NumericTypmodViolated {
        table: TableName,
        column: ColumnName,
        typmod: NumericTypmod,
        row_index: usize,
        value: CellValue,
    },
    #[error("schema NOT NULL violated in `{table}.{column}` at row {row_index}")]
    SchemaNotNullViolated { table: TableName, column: ColumnName, row_index: usize },
    #[error("axiom violated: {axiom:?}")]
    AxiomViolated { axiom: Box<Call> },
    #[error("output columns mismatch: expected {expected:?}, actual {actual:?}")]
    OutputColumnsMismatch { expected: Vec<ColumnName>, actual: Vec<ColumnName> },
    #[error("output bag mismatch: expected {expected:?}, actual {actual:?}")]
    OutputBagMismatch { expected: TableInstance, actual: TableInstance },
    #[error("law was not violated by counterexample: {law:?}")]
    LawNotViolated { law: Box<Call> },
    #[error("law error: {0}")]
    Law(#[from] LawError),
    #[error("unsupported DuckDB value: {0}")]
    UnsupportedDuckDbValue(String),
    #[error("{0} has no exact DuckDB DECIMAL column type")]
    UnsupportedNumericTypmod(NumericTypmod),
    #[error("{value:?} has no DuckDB representation")]
    UnrepresentableInDuckDb { value: CellValue },
    #[error("DuckDB {ty} value {raw} lies outside the PostgreSQL value domain")]
    OutsidePostgresDomain { ty: SqlType, raw: i64 },
}

impl From<duckdb::Error> for OracleError {
    fn from(err: duckdb::Error) -> Self {
        Self::DuckDb(err.to_string())
    }
}
