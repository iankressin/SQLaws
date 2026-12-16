use std::fmt;

use sqlws_ir::{IrError, RelationName, SchemaName, TableName, TableQualifier};

use crate::relation::Relation;

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub struct TableRef {
    pub schema: Option<SchemaName>,
    pub name: RelationName,
}

impl TableRef {
    #[must_use]
    pub fn of(table: &TableName) -> Self {
        Self { schema: Some(table.schema().clone()), name: table.name().clone() }
    }

    #[must_use]
    pub fn qualifier(&self) -> TableQualifier {
        match &self.schema {
            Some(schema) => TableQualifier::qualified(schema.clone(), self.name.clone()),
            None => TableQualifier::unqualified(self.name.clone()),
        }
    }
}

impl fmt::Display for TableRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.qualifier())
    }
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum HostError {
    #[error("unknown table `{0}`")]
    UnknownTable(TableRef),
    #[error(transparent)]
    Ir(#[from] IrError),
}

pub trait Host: fmt::Debug {
    /// # Errors
    /// Returns [`HostError::UnknownTable`] when the host has no table of that name.
    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError>;
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{RelationName, SchemaName, SqlType, TableName};

    use super::{Host, HostError, TableRef};
    use crate::relation::Relation;
    use crate::testing::{PublicHost, public_catalog};

    #[test]
    fn table_ref_prints_with_and_without_a_schema() {
        let bare = TableRef { schema: None, name: RelationName::new("orders") };
        let qualified = TableRef::of(&TableName::qualified("billing", "orders"));
        assert_eq!(bare.to_string(), "orders");
        assert_eq!(qualified.to_string(), "billing.orders");
        assert_eq!(qualified.schema, Some(SchemaName::new("billing")));
        assert_eq!(qualified.qualifier(), TableName::qualified("billing", "orders").qualifier());
    }

    #[test]
    fn host_reads_a_missing_schema_as_public() {
        let catalog = public_catalog(&[("t", &[("a", SqlType::Int), ("b", SqlType::Int)])]);
        let host = PublicHost { catalog: &catalog };
        let relation = host.relation(&TableRef { schema: None, name: RelationName::new("t") });
        let relation = relation.unwrap();
        let expected = Relation::from_table(&catalog, &TableName::public("t")).unwrap();
        assert_eq!(relation.plan(), expected.plan());
        assert_eq!(relation.table(), Some(&TableName::public("t")));
        let nope = TableRef { schema: None, name: RelationName::new("nope") };
        assert_eq!(host.relation(&nope).err(), Some(HostError::UnknownTable(nope)));
    }
}
