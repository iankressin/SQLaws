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

    fn session(search_path: &[&str]) -> SessionSettings {
        SessionSettings {
            search_path: search_path.iter().copied().map(SchemaName::new).collect(),
            ..SessionSettings::default()
        }
    }

    fn orders(schema: Option<&str>) -> TableRef {
        TableRef { schema: schema.map(SchemaName::new), name: RelationName::new("orders") }
    }

    fn resolved(host: &SessionHost<'_>, name: &TableRef) -> Result<Option<TableName>, HostError> {
        host.relation(name).map(|relation| relation.table().cloned())
    }

    #[test]
    fn unqualified_names_take_the_first_search_path_schema_that_holds_them() {
        let catalog = orders_in(&["billing", "public"]);
        let billing_first = session(&["nope", "billing", "public"]);
        let host = SessionHost { catalog: &catalog, session: &billing_first };
        assert_eq!(
            resolved(&host, &orders(None)),
            Ok(Some(TableName::qualified("billing", "orders")))
        );

        let public_only = session(&["public"]);
        let host = SessionHost { catalog: &catalog, session: &public_only };
        assert_eq!(resolved(&host, &orders(None)), Ok(Some(TableName::public("orders"))));
    }

    #[test]
    fn qualified_names_skip_the_search_path() {
        let catalog = orders_in(&["billing", "public"]);
        let settings = session(&["public"]);
        let host = SessionHost { catalog: &catalog, session: &settings };
        assert_eq!(
            resolved(&host, &orders(Some("billing"))),
            Ok(Some(TableName::qualified("billing", "orders")))
        );
    }

    #[test]
    fn missing_tables_are_unknown_table_errors() {
        let catalog = orders_in(&["public"]);
        let settings = session(&["nope"]);
        let host = SessionHost { catalog: &catalog, session: &settings };
        assert_eq!(
            resolved(&host, &orders(None)),
            Err(HostError::Ir(IrError::UnknownTable(orders(None).qualifier())))
        );
        assert_eq!(
            resolved(&host, &orders(Some("billing"))),
            Err(HostError::Ir(IrError::UnknownTable(orders(Some("billing")).qualifier())))
        );
    }
}
