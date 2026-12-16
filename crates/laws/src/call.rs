use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{ColumnName, LawName, RelationName, SchemaName};

use crate::host::TableRef;
use crate::law::LawError;

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub enum Value {
    Table(RelationName),
    Schema(SchemaName),
    Column(ColumnName),
    Columns(Vec<ColumnName>),
    Flag(bool),
    Pairs(Vec<(ColumnName, ColumnName)>),
}

impl Value {
    #[must_use]
    pub fn table(name: &str) -> Self {
        Self::Table(RelationName::new(name))
    }

    #[must_use]
    pub fn schema(name: &str) -> Self {
        Self::Schema(SchemaName::new(name))
    }

    #[must_use]
    pub fn column(name: &str) -> Self {
        Self::Column(ColumnName::new(name))
    }

    #[must_use]
    pub fn columns(names: &[&str]) -> Self {
        Self::Columns(names.iter().copied().map(ColumnName::new).collect())
    }

    #[must_use]
    pub fn pairs(pairs: &[(&str, &str)]) -> Self {
        Self::Pairs(
            pairs
                .iter()
                .map(|&(input, output)| (ColumnName::new(input), ColumnName::new(output)))
                .collect(),
        )
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub struct Call {
    law: LawName,
    values: BTreeMap<String, Value>,
}

impl Call {
    #[must_use]
    pub fn new(law: LawName) -> Self {
        Self { law, values: BTreeMap::new() }
    }

    #[must_use]
    pub fn with(mut self, field: &str, value: Value) -> Self {
        self.values.insert(field.to_owned(), value);
        self
    }

    #[must_use]
    pub const fn law(&self) -> &LawName {
        &self.law
    }

    #[must_use]
    pub fn get(&self, field: &str) -> Option<&Value> {
        self.values.get(field)
    }

    pub fn fields(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.values.iter().map(|(field, value)| (field.as_str(), value))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Args<'a> {
    call: &'a Call,
    read: BTreeSet<&'a str>,
}

impl<'a> Args<'a> {
    pub(crate) const fn new(call: &'a Call) -> Self {
        Self { call, read: BTreeSet::new() }
    }

    pub(crate) fn mark_read(&mut self, field: &'static str) {
        self.read.insert(field);
    }

    pub(crate) fn first_unread(&self) -> Option<&'a str> {
        self.call.fields().map(|(field, _)| field).find(|field| !self.read.contains(field))
    }

    pub(crate) fn column(&mut self, field: &'static str) -> Result<ColumnName, LawError> {
        let value = self.required(field)?;
        let Value::Column(column) = value else {
            return Err(self.wrong_kind(field, "a column"));
        };
        Ok(column.clone())
    }

    pub(crate) fn optional_column(
        &mut self,
        field: &'static str,
    ) -> Result<Option<ColumnName>, LawError> {
        let Some(value) = self.optional(field) else {
            return Ok(None);
        };
        let Value::Column(column) = value else {
            return Err(self.wrong_kind(field, "a column"));
        };
        Ok(Some(column.clone()))
    }

    pub(crate) fn columns(&mut self, field: &'static str) -> Result<Vec<ColumnName>, LawError> {
        let value = self.required(field)?;
        let Value::Columns(columns) = value else {
            return Err(self.wrong_kind(field, "a column list"));
        };
        Ok(columns.clone())
    }

    pub(crate) fn optional_columns(
        &mut self,
        field: &'static str,
    ) -> Result<Vec<ColumnName>, LawError> {
        let Some(value) = self.optional(field) else {
            return Ok(Vec::new());
        };
        let Value::Columns(columns) = value else {
            return Err(self.wrong_kind(field, "a column list"));
        };
        Ok(columns.clone())
    }

    pub(crate) fn flag(&mut self, field: &'static str) -> Result<bool, LawError> {
        let Some(value) = self.optional(field) else {
            return Ok(false);
        };
        let Value::Flag(set) = value else {
            return Err(self.wrong_kind(field, "true or false"));
        };
        Ok(*set)
    }

    pub(crate) fn key_map(
        &mut self,
        field: &'static str,
    ) -> Result<Vec<(ColumnName, ColumnName)>, LawError> {
        let Some(value) = self.optional(field) else {
            return Ok(Vec::new());
        };
        let Value::Pairs(pairs) = value else {
            return Err(self.wrong_kind(field, "a key map"));
        };
        Ok(pairs.clone())
    }

    pub(crate) fn table(
        &mut self,
        table: &'static str,
        schema: &'static str,
    ) -> Result<TableRef, LawError> {
        let Value::Table(name) = self.required(table)? else {
            return Err(self.wrong_kind(table, "a table"));
        };
        let Some(value) = self.optional(schema) else {
            return Ok(TableRef { schema: None, name: name.clone() });
        };
        let Value::Schema(schema_name) = value else {
            return Err(self.wrong_kind(schema, "a schema"));
        };
        Ok(TableRef { schema: Some(schema_name.clone()), name: name.clone() })
    }

    fn optional(&mut self, field: &'static str) -> Option<&'a Value> {
        let value = self.call.get(field)?;
        self.mark_read(field);
        Some(value)
    }

    fn required(&mut self, field: &'static str) -> Result<&'a Value, LawError> {
        self.optional(field)
            .ok_or_else(|| LawError::MissingField { law: self.call.law().clone(), field })
    }

    fn wrong_kind(&self, field: &'static str, expected: &'static str) -> LawError {
        LawError::WrongKind { law: self.call.law().clone(), field, expected }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use sqlws_ir::{ColumnName, LawName, RelationName, SchemaName};

    use super::{Args, Call, Value};
    use crate::law::LawError;

    fn column(name: &str) -> ColumnName {
        ColumnName::new(name)
    }

    #[test]
    fn call_keeps_named_values_and_replaces_a_field_given_twice() {
        let call = Call::new(LawName::new("unique")).with("columns", Value::columns(&["a", "b"]));
        assert_eq!(call.get("columns"), Some(&Value::Columns(vec![column("a"), column("b")])));
        assert_eq!(call.get("x"), None);
        assert_eq!(call.law(), &LawName::new("unique"));
        let twice = Call::new(LawName::new("not_null"))
            .with("column", Value::column("a"))
            .with("column", Value::column("b"));
        assert_eq!(twice.fields().collect::<Vec<_>>(), [("column", &Value::column("b"))]);
    }

    #[test]
    fn value_constructors_build_their_kind() {
        assert_eq!(Value::table("t"), Value::Table(RelationName::new("t")));
        assert_eq!(Value::schema("billing"), Value::Schema(SchemaName::new("billing")));
        assert_eq!(Value::column("a"), Value::Column(column("a")));
        assert_eq!(Value::columns(&[]), Value::Columns(Vec::new()));
        assert_eq!(Value::pairs(&[("a", "x")]), Value::Pairs(vec![(column("a"), column("x"))]));
    }

    fn assert_reads_optional<T: Debug + PartialEq>(
        field: &'static str,
        (given, read_back, absent): (Value, T, T),
        kind: &'static str,
        read: impl Fn(&mut Args<'_>) -> Result<T, LawError>,
    ) {
        let law = LawName::new("law");
        assert_eq!(read(&mut Args::new(&Call::new(law.clone()))), Ok(absent));
        let present = Call::new(law.clone()).with(field, given);
        let mut args = Args::new(&present);
        assert_eq!(read(&mut args), Ok(read_back));
        assert_eq!(args.first_unread(), None);
        let flag = Call::new(law.clone()).with(field, Value::Flag(true));
        let wrong_kind = LawError::WrongKind { law, field, expected: kind };
        assert_eq!(read(&mut Args::new(&flag)), Err(wrong_kind));
    }

    #[test]
    fn optional_readers_read_their_kind_or_nothing() {
        let column_b = (Value::column("b"), Some(column("b")), None);
        assert_reads_optional("output_column", column_b, "a column", |args| {
            args.optional_column("output_column")
        });
        let columns = (Value::columns(&["a", "b"]), vec![column("a"), column("b")], Vec::new());
        assert_reads_optional("by", columns, "a column list", |args| args.optional_columns("by"));
        let pairs = (Value::pairs(&[("a", "x")]), vec![(column("a"), column("x"))], Vec::new());
        assert_reads_optional("by", pairs, "a key map", |args| args.key_map("by"));
    }
}
