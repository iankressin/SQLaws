use crate::support::prelude::*;

#[derive(Debug, Clone, Copy)]
pub(crate) struct CatalogHost<'c> {
    pub(crate) catalog: &'c Catalog,
}

impl Host for CatalogHost<'_> {
    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
        let schema = name.schema.clone().unwrap_or_else(SchemaName::public);
        let table = TableName::new(schema, name.name.clone());
        if self.catalog.table(&table).is_none() {
            return Err(HostError::UnknownTable(name.clone()));
        }
        Ok(Relation::from_table(self.catalog, &table)?)
    }
}
