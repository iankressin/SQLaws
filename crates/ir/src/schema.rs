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
        let mut matches = self.columns.iter().filter(|col| &col.name == column);
        let Some(first) = matches.next() else {
            return Err(IrError::UnknownColumn(ColumnRef::unqualified(column.clone())));
        };
        if matches.next().is_some() {
            return Err(IrError::AmbiguousColumn(column.clone()));
        }
        Ok(first)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Catalog, ColumnDef, OutputColumn, OutputSchema, SqlType, TableSchema};
    use crate::error::IrError;
    use crate::names::{ColumnName, ColumnRef, RelationName, TableName, TableQualifier};

    #[test]
    fn table_schema_and_catalog_lookups_return_expected_entries() {
        let id =
            ColumnDef { name: ColumnName::new("id"), ty: SqlType::Int.into(), nullable: false };
        let note =
            ColumnDef { name: ColumnName::new("note"), ty: SqlType::Text.into(), nullable: true };
        let users = TableSchema { columns: vec![id.clone(), note.clone()] };

        assert_eq!(users.column(&ColumnName::new("id")), Some(&id));
        assert_eq!(users.column(&ColumnName::new("note")), Some(&note));
        assert_eq!(users.column(&ColumnName::new("missing")), None);

        let mut tables = BTreeMap::new();
        tables.insert(TableName::public("users"), users.clone());
        let catalog = Catalog { tables };

        assert_eq!(catalog.table(&TableName::public("users")), Some(&users));
        assert_eq!(catalog.table(&TableName::public("orders")), None);
        assert!(Catalog::default().tables.is_empty());
    }

    fn sample_col(qualifier: Option<TableQualifier>, name: &str, nullable: bool) -> OutputColumn {
        OutputColumn { qualifier, name: ColumnName::new(name), ty: SqlType::Int.into(), nullable }
    }

    #[test]
    fn output_schema_resolve_handles_unique_qualified_unknown_and_ambiguous() {
        let public_orders = Some(TableName::public("orders").qualifier());
        let billing_orders = Some(TableName::qualified("billing", "orders").qualifier());
        let order_id = sample_col(public_orders.clone(), "id", false);
        let billing_order_id = sample_col(billing_orders, "id", true);
        let only_public = sample_col(public_orders, "only_public", false);
        let total = sample_col(None, "total", true);
        let schema = OutputSchema::from_columns(vec![
            order_id.clone(),
            only_public.clone(),
            billing_order_id.clone(),
            total.clone(),
        ]);

        assert_eq!(
            schema
                .resolve(&ColumnRef::qualified(TableName::public("orders"), ColumnName::new("id"))),
            Ok(&order_id)
        );
        assert_eq!(
            schema.resolve(&ColumnRef::qualified(
                TableName::qualified("billing", "orders"),
                ColumnName::new("id"),
            )),
            Ok(&billing_order_id)
        );
        assert_eq!(
            schema.resolve(&ColumnRef::unqualified(ColumnName::new("only_public"))),
            Ok(&only_public)
        );
        assert_eq!(schema.resolve(&ColumnRef::unqualified(ColumnName::new("total"))), Ok(&total));
        assert_eq!(
            schema.resolve(&ColumnRef::unqualified(ColumnName::new("id"))),
            Err(IrError::AmbiguousColumn(ColumnName::new("id")))
        );
        let missing = ColumnRef::qualified(TableName::public("orders"), ColumnName::new("missing"));
        assert_eq!(schema.resolve(&missing), Err(IrError::UnknownColumn(missing)));
        assert_eq!(schema.resolve_unqualified(&ColumnName::new("total")), Ok(&total));
        assert_eq!(
            schema.resolve_unqualified(&ColumnName::new("id")),
            Err(IrError::AmbiguousColumn(ColumnName::new("id")))
        );
        assert_eq!(
            schema.resolve_unqualified(&ColumnName::new("missing")),
            Err(IrError::UnknownColumn(ColumnRef::unqualified(ColumnName::new("missing"))))
        );
    }

    #[test]
    fn output_schema_resolve_detects_ambiguous_table_before_column_lookup() {
        let order_id = OutputColumn {
            qualifier: Some(TableName::public("orders").qualifier()),
            name: ColumnName::new("id"),
            ty: SqlType::Int.into(),
            nullable: false,
        };
        let only_public = OutputColumn {
            qualifier: Some(TableName::public("orders").qualifier()),
            name: ColumnName::new("only_public"),
            ty: SqlType::Int.into(),
            nullable: false,
        };
        let billing_order_id = OutputColumn {
            qualifier: Some(TableName::qualified("billing", "orders").qualifier()),
            name: ColumnName::new("id"),
            ty: SqlType::Int.into(),
            nullable: true,
        };
        let both =
            OutputSchema::from_columns(vec![order_id.clone(), only_public, billing_order_id]);

        assert_eq!(
            both.resolve(&ColumnRef::qualified(RelationName::new("orders"), ColumnName::new("id"))),
            Err(IrError::AmbiguousTable(RelationName::new("orders")))
        );
        assert_eq!(
            both.resolve(&ColumnRef::qualified(
                RelationName::new("orders"),
                ColumnName::new("only_public"),
            )),
            Err(IrError::AmbiguousTable(RelationName::new("orders")))
        );
        let ghost = ColumnRef::qualified(RelationName::new("ghost"), ColumnName::new("id"));
        assert_eq!(both.resolve(&ghost), Err(IrError::UnknownColumn(ghost)));

        let single = OutputSchema::from_columns(vec![order_id.clone()]);
        assert_eq!(
            single
                .resolve(&ColumnRef::qualified(RelationName::new("orders"), ColumnName::new("id"))),
            Ok(&order_id)
        );
        let wrong_schema = ColumnRef::qualified(
            TableQualifier::from_table(&TableName::qualified("billing", "orders")),
            ColumnName::new("id"),
        );
        assert_eq!(single.resolve(&wrong_schema), Err(IrError::UnknownColumn(wrong_schema)));
    }
}
