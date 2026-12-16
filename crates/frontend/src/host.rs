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
    use sqlws_ir::{
        Catalog, ColumnDef, ColumnName, IrError, RelationName, SchemaName, SqlType, TableName,
        TableSchema,
    };
    use sqlws_laws::{Host, HostError, TableRef};

    use super::SessionHost;
    use crate::temporal::SessionSettings;

    fn orders_in(schemas: &[&str]) -> Catalog {
        let columns = vec![ColumnDef {
            name: ColumnName::new("amount"),
            ty: SqlType::Int.into(),
            nullable: true,
        }];
        let tables = schemas.iter().map(|schema| {
            (TableName::qualified(*schema, "orders"), TableSchema { columns: columns.clone() })
        });
        Catalog { tables: tables.collect() }
    }

    fn orders(schema: Option<&str>) -> TableRef {
        TableRef { schema: schema.map(SchemaName::new), name: RelationName::new("orders") }
    }

    /// Catalog schemas holding `orders`, the search path, the name's schema, the resolution.
    type Case = (&'static [&'static str], &'static [&'static str], Option<&'static str>, Resolved);

    type Resolved = Result<Option<TableName>, HostError>;

    #[test]
    fn resolves_through_the_search_path_unless_qualified_and_reports_unknown_tables() {
        let in_billing = Ok(Some(TableName::qualified("billing", "orders")));
        let unknown =
            |schema| Err(HostError::Ir(IrError::UnknownTable(orders(schema).qualifier())));
        let cases: [Case; 5] = [
            (&["billing", "public"], &["nope", "billing", "public"], None, in_billing.clone()),
            (&["billing", "public"], &["public"], None, Ok(Some(TableName::public("orders")))),
            (&["billing", "public"], &["public"], Some("billing"), in_billing),
            (&["public"], &["nope"], None, unknown(None)),
            (&["public"], &["nope"], Some("billing"), unknown(Some("billing"))),
        ];
        for (schemas, search_path, schema, expected) in cases {
            let catalog = orders_in(schemas);
            let search_path = search_path.iter().copied().map(SchemaName::new).collect();
            let session = SessionSettings { search_path, ..SessionSettings::default() };
            let host = SessionHost { catalog: &catalog, session: &session };
            let resolved = host.relation(&orders(schema)).map(|relation| relation.table().cloned());
            let path = &session.search_path;
            assert_eq!(resolved, expected, "{schema:?} via {path:?} in {schemas:?}");
        }
    }
}
