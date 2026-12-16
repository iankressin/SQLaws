use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::IrError;
use crate::names::{ColumnName, ColumnRef, TableName, TableQualifier};
use crate::numeric::NumericTypmod;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum SqlType {
    Int,
    Bool,
    Text,
    Date,
    Timestamp,
    TimestampTz,
    Numeric,
    Opaque,
}

impl SqlType {
    #[must_use]
    pub const fn is_orderable(self) -> bool {
        match self {
            Self::Int | Self::Date | Self::Timestamp | Self::TimestampTz | Self::Numeric => true,
            Self::Bool | Self::Text | Self::Opaque => false,
        }
    }

    /// Whether values of the type are numbers, which arithmetic, SUM and AVG accept.
    #[must_use]
    pub const fn is_numeric(self) -> bool {
        match self {
            Self::Int | Self::Numeric => true,
            Self::Bool
            | Self::Text
            | Self::Date
            | Self::Timestamp
            | Self::TimestampTz
            | Self::Opaque => false,
        }
    }
}

/// A text collation whose ordering the verifier models.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Collation {
    BuiltinCUtf8,
}

/// The type of a column or expression, with the modifiers `PostgreSQL` attaches to it.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ColumnType {
    pub sql: SqlType,
    pub typmod: Option<NumericTypmod>,
    pub collation: Option<Collation>,
}

impl ColumnType {
    #[must_use]
    pub const fn numeric(typmod: Option<NumericTypmod>) -> Self {
        Self { sql: SqlType::Numeric, typmod, collation: None }
    }
}

impl From<SqlType> for ColumnType {
    fn from(sql: SqlType) -> Self {
        Self { sql, typmod: None, collation: None }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: ColumnName,
    pub ty: ColumnType,
    pub nullable: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct TableSchema {
    pub columns: Vec<ColumnDef>,
}

impl TableSchema {
    #[must_use]
    pub fn column(&self, name: &ColumnName) -> Option<&ColumnDef> {
        self.columns.iter().find(|column| &column.name == name)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Catalog {
    pub tables: BTreeMap<TableName, TableSchema>,
}

impl Catalog {
    #[must_use]
    pub fn table(&self, name: &TableName) -> Option<&TableSchema> {
        self.tables.get(name)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct OutputColumn {
    pub qualifier: Option<TableQualifier>,
    pub name: ColumnName,
    pub ty: ColumnType,
    pub nullable: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct OutputSchema {
    pub columns: Vec<OutputColumn>,
    #[serde(default)]
    pub scopes: BTreeSet<TableQualifier>,
}

impl OutputSchema {
    /// The columns of base table `name`, visible by its table name.
    #[must_use]
    pub fn of_table(name: &TableName, table: &TableSchema) -> Self {
        let columns = table
            .columns
            .iter()
            .map(|col| OutputColumn {
                qualifier: None,
                name: col.name.clone(),
                ty: col.ty,
                nullable: col.nullable,
            })
            .collect();
        Self::with_scopes(columns, BTreeSet::new()).requalified(name.qualifier())
    }

    /// The same columns, all visible only through `qualifier`.
    #[must_use]
    pub fn requalified(self, qualifier: TableQualifier) -> Self {
        let columns = self
            .columns
            .into_iter()
            .map(|col| OutputColumn { qualifier: Some(qualifier.clone()), ..col })
            .collect();
        Self::with_scopes(columns, BTreeSet::from([qualifier]))
    }

    #[must_use]
    pub fn from_columns(columns: Vec<OutputColumn>) -> Self {
        let scopes = columns.iter().filter_map(|col| col.qualifier.clone()).collect();
        Self { columns, scopes }
    }

    #[must_use]
    pub const fn with_scopes(columns: Vec<OutputColumn>, scopes: BTreeSet<TableQualifier>) -> Self {
        Self { columns, scopes }
    }

    #[must_use]
    pub fn visible_scopes(&self) -> BTreeSet<TableQualifier> {
        let mut visible = self.scopes.clone();
        visible.extend(self.columns.iter().filter_map(|col| col.qualifier.clone()));
        visible
    }

    /// # Errors
    /// Returns [`IrError::AmbiguousTable`] if `col_ref`'s table qualifier matches multiple scopes,
    /// [`IrError::UnknownColumn`] if no column matches `col_ref`, or [`IrError::AmbiguousColumn`]
    /// if multiple columns match.
    pub fn resolve(&self, col_ref: &ColumnRef) -> Result<&OutputColumn, IrError> {
        let index = self.position(col_ref)?;
        self.columns.get(index).ok_or_else(|| IrError::UnknownColumn(col_ref.clone()))
    }

    /// The index of the column `col_ref` names.
    ///
    /// # Errors
    /// Returns the same errors as [`OutputSchema::resolve`].
    pub fn position(&self, col_ref: &ColumnRef) -> Result<usize, IrError> {
        if let Some(table) = &col_ref.table {
            // PostgreSQL resolves a qualified table reference before looking up the column name,
            // so `orders.only_s1` is ambiguous whenever both `s1.orders` and `s2.orders` are in scope.
            let visible = self.visible_scopes();
            let mut matching_scopes = visible.iter().filter(|scope| table.matches_scope(scope));
            let Some(first_scope) = matching_scopes.next() else {
                return Err(IrError::UnknownColumn(col_ref.clone()));
            };
            if matching_scopes.any(|scope| scope != first_scope) {
                return Err(IrError::AmbiguousTable(table.name().clone()));
            }
        }
        let mut matches = self.columns.iter().enumerate().filter_map(|(index, col)| {
            col_ref.matches(col.qualifier.as_ref(), &col.name).then_some(index)
        });
        let Some(first) = matches.next() else {
            return Err(IrError::UnknownColumn(col_ref.clone()));
        };
        if matches.next().is_some() {
            return Err(IrError::AmbiguousColumn(col_ref.column.clone()));
        }
        Ok(first)
    }

    /// # Errors
    /// Returns [`IrError::UnknownColumn`] if no column matches `column`, or
    /// [`IrError::AmbiguousColumn`] if multiple columns share `column`.
    pub fn resolve_unqualified(&self, column: &ColumnName) -> Result<&OutputColumn, IrError> {
        self.resolve(&ColumnRef::unqualified(column.clone()))
    }
}
