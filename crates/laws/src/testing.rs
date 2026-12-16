use sqlws_ir::{Catalog, ColumnDef, ColumnName, SchemaName, SqlType, TableName, TableSchema};

use crate::host::{Host, HostError, TableRef};
use crate::relation::Relation;

#[derive(Debug, Clone, Copy)]
pub(crate) struct PublicHost<'c> {
    pub(crate) catalog: &'c Catalog,
}

impl Host for PublicHost<'_> {
    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
        let schema = name.schema.clone().unwrap_or_else(SchemaName::public);
        let table = TableName::new(schema, name.name.clone());
        if self.catalog.table(&table).is_none() {
            return Err(HostError::UnknownTable(name.clone()));
        }
        Ok(Relation::from_table(self.catalog, &table)?)
    }
}

pub(crate) fn public_catalog(tables: &[(&str, &[(&str, SqlType)])]) -> Catalog {
    let tables = tables
        .iter()
        .map(|(name, columns)| (TableName::public(*name), nullable_columns(columns)))
        .collect();
    Catalog { tables }
}

fn nullable_columns(columns: &[(&str, SqlType)]) -> TableSchema {
    let columns = columns
        .iter()
        .map(|(name, ty)| ColumnDef {
            name: ColumnName::new(*name),
            ty: (*ty).into(),
            nullable: true,
        })
        .collect();
    TableSchema { columns }
}
