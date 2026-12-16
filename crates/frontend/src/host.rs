use sqlws_ir::Catalog;
use sqlws_laws::{Host, HostError, Relation, TableRef};

use crate::temporal::SessionSettings;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionHost<'c> {
    pub(crate) catalog: &'c Catalog,
    pub(crate) session: &'c SessionSettings,
}

impl Host for SessionHost<'_> {
    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
        let table = self.session.resolve_table(self.catalog, &name.qualifier())?;
        Ok(Relation::from_table(self.catalog, &table)?)
    }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{IrError, RelationName, SchemaName};
    use sqlws_laws::{Host, HostError, TableRef};

    use super::SessionHost;
    use crate::parse_schema_toml;

    #[test]
    fn missing_relations_keep_the_requested_qualifier_in_the_ir_error() {
        let schema = parse_schema_toml(
            r#"
tables = [{ name = "orders", columns = [{ name = "amount", type = "int" }] }]
[session]
search_path = ["nope"]
"#,
        )
        .expect("valid catalog");
        let host = SessionHost { catalog: schema.catalog(), session: schema.session() };
        for schema in [None, Some(SchemaName::new("billing"))] {
            let table = TableRef { schema, name: RelationName::new("orders") };
            let error = HostError::Ir(IrError::UnknownTable(table.qualifier()));
            assert_eq!(host.relation(&table).err(), Some(error));
        }
    }
}
