use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

macro_rules! string_name {
    ($name:ident) => {
        #[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn new(name: impl Into<String>) -> Self {
                Self(name.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

string_name!(SchemaName);
string_name!(RelationName);
string_name!(ColumnName);
string_name!(LawName);

impl SchemaName {
    pub const PUBLIC: &str = "public";

    #[must_use]
    pub fn public() -> Self {
        Self::new(Self::PUBLIC)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct TableName {
    schema: SchemaName,
    name: RelationName,
}

impl TableName {
    #[must_use]
    pub const fn new(schema: SchemaName, name: RelationName) -> Self {
        Self { schema, name }
    }

    #[must_use]
    pub fn qualified(schema: impl Into<String>, name: impl Into<String>) -> Self {
        Self { schema: SchemaName::new(schema), name: RelationName::new(name) }
    }

    #[must_use]
    pub fn public(name: impl Into<String>) -> Self {
        Self { schema: SchemaName::public(), name: RelationName::new(name) }
    }

    #[must_use]
    pub const fn schema(&self) -> &SchemaName {
        &self.schema
    }

    #[must_use]
    pub const fn name(&self) -> &RelationName {
        &self.name
    }

    #[must_use]
    pub fn qualifier(&self) -> TableQualifier {
        TableQualifier::from_table(self)
    }
}

impl fmt::Display for TableName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_qualified_name(Some(&self.schema), &self.name, f)
    }
}

impl Serialize for TableName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TableName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let visitor = CanonicalTextVisitor {
            expecting: "a canonical schema-qualified table name such as `public.orders`",
            invalid: "table name",
            parse: parse_canonical_table_name,
        };
        deserializer.deserialize_str(visitor)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct TableQualifier {
    schema: Option<SchemaName>,
    name: RelationName,
}

impl TableQualifier {
    #[must_use]
    pub const fn unqualified(name: RelationName) -> Self {
        Self { schema: None, name }
    }

    #[must_use]
    pub const fn qualified(schema: SchemaName, name: RelationName) -> Self {
        Self { schema: Some(schema), name }
    }

    #[must_use]
    pub fn from_table(table: &TableName) -> Self {
        Self { schema: Some(table.schema.clone()), name: table.name.clone() }
    }

    #[must_use]
    pub const fn schema(&self) -> Option<&SchemaName> {
        self.schema.as_ref()
    }

    #[must_use]
    pub const fn name(&self) -> &RelationName {
        &self.name
    }

    // PostgreSQL FROM-item reference matching: an unqualified qualifier `t` matches an alias `t`
    // or an unaliased base table `s.t`; a schema-qualified `s.t` matches only unaliased `s.t`.
    #[must_use]
    pub fn matches_scope(&self, scope: &Self) -> bool {
        self.name == scope.name
            && self.schema.as_ref().is_none_or(|schema| scope.schema.as_ref() == Some(schema))
    }

    // PostgreSQL FROM-clause scope conflict (checkNameSpaceConflicts): two items conflict when
    // they share a bare name and either lacks a schema (alias or CTE) or both share a schema.
    #[must_use]
    pub fn conflicts_with(&self, other: &Self) -> bool {
        self.name == other.name
            && (self.schema.is_none() || other.schema.is_none() || self.schema == other.schema)
    }
}

impl From<TableName> for TableQualifier {
    fn from(table: TableName) -> Self {
        Self { schema: Some(table.schema), name: table.name }
    }
}

impl From<RelationName> for TableQualifier {
    fn from(name: RelationName) -> Self {
        Self::unqualified(name)
    }
}

impl fmt::Display for TableQualifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_qualified_name(self.schema.as_ref(), &self.name, f)
    }
}

impl Serialize for TableQualifier {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TableQualifier {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let visitor = CanonicalTextVisitor {
            expecting: "a canonical table qualifier such as `orders` or `public.orders`",
            invalid: "table qualifier",
            parse: parse_canonical_table_qualifier,
        };
        deserializer.deserialize_str(visitor)
    }
}

/// Deserializes the canonical text of a name, as its `Display` writes it.
struct CanonicalTextVisitor<T> {
    expecting: &'static str,
    invalid: &'static str,
    parse: fn(&str) -> Option<T>,
}

impl<T> Visitor<'_> for CanonicalTextVisitor<T> {
    type Value = T;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.expecting)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<T, E> {
        (self.parse)(value)
            .ok_or_else(|| E::custom(format!("invalid canonical {} `{value}`", self.invalid)))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ColumnRef {
    pub table: Option<TableQualifier>,
    pub column: ColumnName,
}

impl ColumnRef {
    #[must_use]
    pub const fn unqualified(column: ColumnName) -> Self {
        Self { table: None, column }
    }

    #[must_use]
    pub fn qualified(table: impl Into<TableQualifier>, column: ColumnName) -> Self {
        Self { table: Some(table.into()), column }
    }

    #[must_use]
    pub fn matches(&self, qualifier: Option<&TableQualifier>, name: &ColumnName) -> bool {
        &self.column == name
            && self
                .table
                .as_ref()
                .is_none_or(|table| qualifier.is_some_and(|scope| table.matches_scope(scope)))
    }
}

fn write_qualified_name(
    schema: Option<&SchemaName>,
    name: &RelationName,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    if let Some(schema) = schema {
        write!(f, "{}.", SqlIdent(schema.as_str()))?;
    }
    write!(f, "{}", SqlIdent(name.as_str()))
}

/// Displays an identifier as SQL, double-quoted unless it is a plain lowercase identifier.
pub(crate) struct SqlIdent<'a>(pub(crate) &'a str);

impl fmt::Display for SqlIdent<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if is_unquoted_sql_ident(self.0) {
            return f.write_str(self.0);
        }
        write_quoted(self.0, '"', f)
    }
}

// SQL quotes identifiers in double quotes and string literals in single quotes, and doubles the
// quote character to write it inside the quoted text.
pub(crate) fn write_quoted(text: &str, quote: char, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let doubled = text.replace(quote, &format!("{quote}{quote}"));
    write!(f, "{quote}{doubled}{quote}")
}

fn is_unquoted_sql_ident(name: &str) -> bool {
    let mut bytes = name.bytes();
    let valid_start = bytes.next().is_some_and(|byte| byte.is_ascii_lowercase() || byte == b'_');
    valid_start
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn parse_sql_ident(input: &str) -> Option<(String, &str)> {
    if let Some(rest) = input.strip_prefix('"') {
        return parse_quoted_sql_ident(rest);
    }
    let end = input.find('.').unwrap_or(input.len());
    let (ident, rest) = input.split_at_checked(end)?;
    is_unquoted_sql_ident(ident).then(|| (ident.to_owned(), rest))
}

fn parse_quoted_sql_ident(rest: &str) -> Option<(String, &str)> {
    let mut ident = String::new();
    let mut remaining = rest;
    loop {
        let (chunk, after_quote) = remaining.split_once('"')?;
        ident.push_str(chunk);
        let Some(after_doubled_quote) = after_quote.strip_prefix('"') else {
            return Some((ident, after_quote));
        };
        ident.push('"');
        remaining = after_doubled_quote;
    }
}

fn parse_canonical_table_name(input: &str) -> Option<TableName> {
    let qualifier = parse_canonical_table_qualifier(input)?;
    Some(TableName::new(qualifier.schema?, qualifier.name))
}

fn parse_canonical_table_qualifier(input: &str) -> Option<TableQualifier> {
    let (first, rest) = parse_sql_ident(input)?;
    if rest.is_empty() {
        return Some(TableQualifier::unqualified(RelationName::new(first)));
    }
    let (second, tail) = parse_sql_ident(rest.strip_prefix('.')?)?;
    let qualified = TableQualifier::qualified(SchemaName::new(first), RelationName::new(second));
    tail.is_empty().then_some(qualified)
}
