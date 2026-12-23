use crate::support::prelude::*;

#[derive(Debug, Clone, Copy)]
pub(crate) struct CatalogHost<'c> {
    pub(crate) catalog: &'c Catalog,
}

impl Host for CatalogHost<'_> {
    fn zero_divisors(&self) -> Result<&[ZeroDivisorSite], HostError> {
        Ok(&[])
    }

    fn query_output<'a>(
        &'a self,
        subject: &'a Relation<'_>,
    ) -> Result<&'a OutputSchema, HostError> {
        Ok(subject.columns())
    }

    fn reference_names(&self) -> Vec<String> {
        self.catalog
            .tables
            .keys()
            .filter(|table| table.schema() == &SchemaName::public())
            .map(|table| format!("{}.sql", table.name()))
            .collect()
    }

    fn reference(&self, name: &str) -> Result<Relation<'_>, HostError> {
        let table = name
            .strip_suffix(".sql")
            .ok_or_else(|| HostError::UnknownReference(name.to_owned()))?;
        self.relation(&TableRef::of(&TableName::public(table)))
    }

    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
        let schema = name.schema.clone().unwrap_or_else(SchemaName::public);
        let table = TableName::new(schema, name.name.clone());
        if self.catalog.table(&table).is_none() {
            return Err(HostError::UnknownTable(name.clone()));
        }
        Ok(Relation::from_table(self.catalog, &table)?)
    }

    fn predicate(
        &self,
        condition: &SqlText,
        over: &Relation<'_>,
    ) -> Result<ScalarExpression, HostError> {
        let parsed = condition.as_str().rsplit_once(" > ");
        let parsed = parsed.and_then(|(column, value)| Some((column, value.parse().ok()?)));
        let (column, value) = parsed.ok_or_else(|| HostError::Condition {
            condition: condition.clone(),
            reason: "expected `column > integer`".to_owned(),
        })?;
        let column = over.col(&ColumnName::new(column.trim_matches('"')))?;
        let value = ScalarExpression::Literal(Literal::Int(value));
        Ok(ScalarExpression::binary(BinaryOp::Gt, column, value))
    }
}

#[derive(Debug)]
pub(crate) struct QueryHost<'a> {
    pub(crate) tables: CatalogHost<'a>,
    pub(crate) zero_divisors: &'a [ZeroDivisorSite],
}

impl Host for QueryHost<'_> {
    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
        self.tables.relation(name)
    }

    fn query_output<'a>(
        &'a self,
        subject: &'a Relation<'_>,
    ) -> Result<&'a OutputSchema, HostError> {
        self.tables.query_output(subject)
    }

    fn reference_names(&self) -> Vec<String> {
        self.tables.reference_names()
    }

    fn reference(&self, name: &str) -> Result<Relation<'_>, HostError> {
        self.tables.reference(name)
    }

    fn zero_divisors(&self) -> Result<&[ZeroDivisorSite], HostError> {
        Ok(self.zero_divisors)
    }

    fn predicate(
        &self,
        condition: &SqlText,
        over: &Relation<'_>,
    ) -> Result<ScalarExpression, HostError> {
        self.tables.predicate(condition, over)
    }
}
