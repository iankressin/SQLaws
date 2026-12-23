use std::fmt;

use sqlws_ir::{
    IrError, OutputSchema, RelationName, ScalarExpression, SchemaName, TableName, TableQualifier,
    ZeroDivisorSite,
};

use crate::relation::Relation;
use crate::sql_text::SqlText;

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
    #[error("reference query `{0}` is unavailable")]
    UnknownReference(String),
    #[error("the query output descriptor is unavailable")]
    MissingOutput,
    #[error("the query was not inspected for divisions")]
    MissingOperands,
    #[error("cannot use condition `{condition}`: {reason}")]
    Condition { condition: SqlText, reason: String },
    #[error(transparent)]
    Ir(#[from] IrError),
}

pub trait Host: fmt::Debug {
    /// # Errors
    /// Returns an error when the query was not inspected for division operands.
    fn zero_divisors(&self) -> Result<&[ZeroDivisorSite], HostError> {
        Err(HostError::MissingOperands)
    }

    fn reference_names(&self) -> Vec<String> {
        Vec::new()
    }

    /// # Errors
    /// Returns an error if the reference is missing or its plan is invalid.
    fn reference(&self, name: &str) -> Result<Relation<'_>, HostError> {
        Err(HostError::UnknownReference(name.to_owned()))
    }

    /// # Errors
    /// Returns an error when the visible column names and types are unavailable.
    fn query_output<'a>(
        &'a self,
        _subject: &'a Relation<'_>,
    ) -> Result<&'a OutputSchema, HostError> {
        Err(HostError::MissingOutput)
    }

    /// Lowers a SQL condition on the columns of one row of `over`.
    ///
    /// # Errors
    /// Returns [`HostError::Condition`] when the host cannot read the condition.
    fn predicate(
        &self,
        condition: &SqlText,
        _over: &Relation<'_>,
    ) -> Result<ScalarExpression, HostError> {
        let reason = "this host reads no SQL".to_owned();
        Err(HostError::Condition { condition: condition.clone(), reason })
    }

    /// # Errors
    /// Returns [`HostError::UnknownTable`] when the host has no table of that name.
    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{PublicHost, schema_catalog};

    #[test]
    fn table_ref_prints_with_and_without_a_schema() {
        let bare = TableRef { schema: None, name: RelationName::new("orders") };
        let qualified = TableRef::of(&TableName::qualified("billing", "orders"));
        assert_eq!(bare.to_string(), "orders");
        assert_eq!(qualified.to_string(), "billing.orders");
        assert_eq!(qualified.qualifier(), TableName::qualified("billing", "orders").qualifier());
    }

    #[test]
    fn unavailable_query_metadata_is_not_an_empty_result() {
        let catalog = schema_catalog(&["t: a int"]);
        let host = PublicHost { catalog: &catalog };
        let subject = Relation::from_table(&catalog, &TableName::public("t")).unwrap();
        assert_eq!(host.query_output(&subject), Err(HostError::MissingOutput));
        assert_eq!(host.zero_divisors(), Err(HostError::MissingOperands));
    }

    #[test]
    fn a_host_without_sql_refuses_every_condition() {
        #[derive(Debug)]
        struct NoSql;
        impl Host for NoSql {
            fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
                Err(HostError::UnknownTable(name.clone()))
            }
        }
        let catalog = schema_catalog(&["t: a int"]);
        let table = Relation::from_table(&catalog, &TableName::public("t")).unwrap();
        let error = NoSql.predicate(&SqlText::new("a > 0").unwrap(), &table).unwrap_err();
        let expected = "cannot use condition `a > 0`: this host reads no SQL";
        assert_eq!(error.to_string(), expected);
    }

    #[test]
    fn host_reads_a_missing_schema_as_public() {
        let catalog = schema_catalog(&["t: a int, b int"]);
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
