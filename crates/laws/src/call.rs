use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{ColumnName, LawName, RelationName, SchemaName};

use crate::host::TableRef;
use crate::law::LawError;
use crate::output::OutputContract;

/// An input after the first of a law that adds several. `column` is set when the law sums a column.
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub struct Input {
    pub table: TableRef,
    pub column: Option<ColumnName>,
}

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub enum Value {
    Table(RelationName),
    Schema(SchemaName),
    Column(ColumnName),
    Columns(Vec<ColumnName>),
    Output(OutputContract),
    Reference(String),
    Keyword(&'static str),
    Flag(bool),
    Pairs(Vec<(ColumnName, ColumnName)>),
    Inputs(Vec<Input>),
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
        let pairs = pairs.iter().map(|&(from, to)| (ColumnName::new(from), ColumnName::new(to)));
        Self::Pairs(pairs.collect())
    }
}

pub(crate) type KeyPairs = Vec<(ColumnName, ColumnName)>;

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

    pub(crate) fn with_table(self, table: &str, schema: &str, input: TableRef) -> Self {
        let call = self.with(table, Value::Table(input.name));
        match input.schema {
            Some(name) => call.with(schema, Value::Schema(name)),
            None => call,
        }
    }

    #[must_use]
    pub const fn law(&self) -> &LawName {
        &self.law
    }

    #[must_use]
    pub fn get(&self, field: &str) -> Option<&Value> {
        self.values.get(field)
    }

    pub fn references(&self) -> impl Iterator<Item = &str> {
        self.values.values().filter_map(|value| {
            if let Value::Reference(path) = value { Some(path.as_str()) } else { None }
        })
    }

    pub fn fields(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.values.iter().map(|(field, value)| (field.as_str(), value))
    }

    /// Whether the call adds inputs to its first one, which only a query law can do.
    pub(crate) fn adds_inputs(&self) -> bool {
        self.values
            .values()
            .any(|value| matches!(value, Value::Inputs(inputs) if !inputs.is_empty()))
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

    pub(crate) fn keyword(&mut self, field: &'static str) -> Result<&'static str, LawError> {
        self.read(field, "a keyword", |value| {
            if let Value::Keyword(word) = value { Some(*word) } else { None }
        })?
        .ok_or_else(|| self.missing(field))
    }

    pub(crate) fn reference(&mut self, field: &'static str) -> Result<String, LawError> {
        self.read(field, "a reference query", |value| {
            if let Value::Reference(path) = value { Some(path.clone()) } else { None }
        })?
        .ok_or_else(|| self.missing(field))
    }

    pub(crate) fn output(&mut self, field: &'static str) -> Result<OutputContract, LawError> {
        self.read(field, "an output declaration", |value| {
            if let Value::Output(output) = value { Some(output.clone()) } else { None }
        })?
        .ok_or_else(|| self.missing(field))
    }

    pub(crate) fn column(&mut self, field: &'static str) -> Result<ColumnName, LawError> {
        let column = self.optional_column(field)?;
        column.ok_or_else(|| self.missing(field))
    }

    pub(crate) fn optional_column(
        &mut self,
        field: &'static str,
    ) -> Result<Option<ColumnName>, LawError> {
        self.read(field, "a column", |value| {
            if let Value::Column(column) = value { Some(column.clone()) } else { None }
        })
    }

    pub(crate) fn columns(&mut self, field: &'static str) -> Result<Vec<ColumnName>, LawError> {
        let columns = self.optional_columns(field)?;
        columns.ok_or_else(|| self.missing(field))
    }

    pub(crate) fn optional_columns(
        &mut self,
        field: &'static str,
    ) -> Result<Option<Vec<ColumnName>>, LawError> {
        self.read(field, "a column list", |value| {
            if let Value::Columns(columns) = value { Some(columns.clone()) } else { None }
        })
    }

    pub(crate) fn flag(&mut self, field: &'static str) -> Result<bool, LawError> {
        let flag = self.read(field, "true or false", |value| {
            if let Value::Flag(set) = value { Some(*set) } else { None }
        })?;
        Ok(flag.unwrap_or(false))
    }

    pub(crate) fn key_map(&mut self, field: &'static str) -> Result<KeyPairs, LawError> {
        let pairs = self.read(field, "a key map", |value| {
            if let Value::Pairs(pairs) = value { Some(pairs.clone()) } else { None }
        })?;
        Ok(pairs.unwrap_or_default())
    }

    pub(crate) fn inputs(&mut self, field: &'static str) -> Result<Vec<Input>, LawError> {
        let inputs = self.read(field, "a list of inputs", |value| {
            if let Value::Inputs(inputs) = value { Some(inputs.clone()) } else { None }
        })?;
        Ok(inputs.unwrap_or_default())
    }

    pub(crate) fn tables(&mut self, field: &'static str) -> Result<Vec<TableRef>, LawError> {
        let tables = self.read(field, "a list of tables", |value| {
            let Value::Inputs(inputs) = value else { return None };
            let table = |input: &Input| input.column.is_none().then(|| input.table.clone());
            inputs.iter().map(table).collect::<Option<Vec<_>>>()
        })?;
        Ok(tables.unwrap_or_default())
    }

    pub(crate) fn table_columns(
        &mut self,
        field: &'static str,
    ) -> Result<Vec<(TableRef, ColumnName)>, LawError> {
        let columns = self.read(field, "a list of table columns", |value| {
            let Value::Inputs(inputs) = value else { return None };
            let column = |input: &Input| Some((input.table.clone(), input.column.clone()?));
            inputs.iter().map(column).collect::<Option<Vec<_>>>()
        })?;
        Ok(columns.unwrap_or_default())
    }

    pub(crate) fn table(
        &mut self,
        table: &'static str,
        schema: &'static str,
    ) -> Result<TableRef, LawError> {
        let name = self.read(table, "a table", |value| {
            if let Value::Table(name) = value { Some(name.clone()) } else { None }
        })?;
        let name = name.ok_or_else(|| self.missing(table))?;
        let schema = self.read(schema, "a schema", |value| {
            if let Value::Schema(schema) = value { Some(schema.clone()) } else { None }
        })?;
        Ok(TableRef { schema, name })
    }

    fn read<T>(
        &mut self,
        field: &'static str,
        expected: &'static str,
        of_kind: fn(&Value) -> Option<T>,
    ) -> Result<Option<T>, LawError> {
        let Some(value) = self.call.get(field) else {
            return Ok(None);
        };
        self.mark_read(field);
        let wrong_kind = || LawError::WrongKind { law: self.call.law().clone(), field, expected };
        of_kind(value).map(Some).ok_or_else(wrong_kind)
    }

    fn missing(&self, field: &'static str) -> LawError {
        LawError::MissingField { law: self.call.law().clone(), field }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use super::*;
    use crate::testing::name;

    #[test]
    fn call_keeps_named_values_and_replaces_a_field_given_twice() {
        let call = Call::new(LawName::new("unique")).with("columns", Value::columns(&["a", "b"]));
        assert_eq!(call.get("columns"), Some(&Value::Columns(vec![name("a"), name("b")])));
        assert_eq!(call.get("x"), None);
        assert_eq!(call.law(), &LawName::new("unique"));
        let twice = Call::new(LawName::new("not_null"))
            .with("column", Value::column("a"))
            .with("column", Value::column("b"));
        assert_eq!(twice.fields().collect::<Vec<_>>(), [("column", &Value::column("b"))]);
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
        let column_b = (Value::column("b"), Some(name("b")), None);
        assert_reads_optional("output_column", column_b, "a column", |args| {
            args.optional_column("output_column")
        });
        let columns = (Value::columns(&["a", "b"]), Some(vec![name("a"), name("b")]), None);
        assert_reads_optional("by", columns, "a column list", |args| args.optional_columns("by"));
        let pairs = (Value::pairs(&[("a", "x")]), vec![(name("a"), name("x"))], Vec::new());
        assert_reads_optional("by", pairs, "a key map", |args| args.key_map("by"));
        let web = TableRef { schema: None, name: RelationName::new("web") };
        let whole = vec![Input { table: web.clone(), column: None }];
        let summed = vec![Input { table: web.clone(), column: Some(name("amount")) }];
        let inputs = (Value::Inputs(summed.clone()), summed.clone(), Vec::new());
        assert_reads_optional("more", inputs, "a list of inputs", |args| args.inputs("more"));
        let tables = (Value::Inputs(whole.clone()), vec![web.clone()], Vec::new());
        assert_reads_optional("more", tables, "a list of tables", |args| args.tables("more"));
        let columns = (Value::Inputs(summed.clone()), vec![(web, name("amount"))], Vec::new());
        assert_reads_optional("more", columns, "a list of table columns", |args| {
            args.table_columns("more")
        });

        let more = |inputs| Call::new(LawName::new("law")).with("more", Value::Inputs(inputs));
        assert!(Args::new(&more(summed)).tables("more").is_err());
        assert!(Args::new(&more(whole)).table_columns("more").is_err());
    }
}
