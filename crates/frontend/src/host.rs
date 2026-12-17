use std::collections::BTreeMap;

use sqlws_ir::{Catalog, OutputSchema, RelationalExpression, ZeroDivisorSite};
use sqlws_laws::{Host, HostError, Relation, TableRef};

use crate::temporal::SessionSettings;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionHost<'c> {
    pub(crate) catalog: &'c Catalog,
    pub(crate) zero_divisors: Option<&'c [ZeroDivisorSite]>,
    pub(crate) output: Option<&'c OutputSchema>,
    pub(crate) references: Option<&'c BTreeMap<String, RelationalExpression>>,
    pub(crate) session: &'c SessionSettings,
}

impl Host for SessionHost<'_> {
    fn zero_divisors(&self) -> Result<&[ZeroDivisorSite], HostError> {
        self.zero_divisors.ok_or(HostError::MissingOperands)
    }

    fn reference_names(&self) -> Vec<String> {
        self.references.into_iter().flat_map(BTreeMap::keys).cloned().collect()
    }

    fn reference(&self, name: &str) -> Result<Relation<'_>, HostError> {
        let plan = self
            .references
            .and_then(|r| r.get(name))
            .ok_or_else(|| HostError::UnknownReference(name.to_owned()))?;
        Ok(Relation::from_plan(self.catalog, plan.clone())?)
    }

    fn query_output<'a>(
        &'a self,
        _subject: &'a Relation<'_>,
    ) -> Result<&'a OutputSchema, HostError> {
        self.output.ok_or(HostError::MissingOutput)
    }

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
        let host = SessionHost {
            catalog: schema.catalog(),
            zero_divisors: None,
            session: schema.session(),
            output: None,
            references: None,
        };
        for schema in [None, Some(SchemaName::new("billing"))] {
            let table = TableRef { schema, name: RelationName::new("orders") };
            let error = HostError::Ir(IrError::UnknownTable(table.qualifier()));
            assert_eq!(host.relation(&table).err(), Some(error));
        }
    }
}
