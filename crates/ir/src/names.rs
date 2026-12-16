use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

macro_rules! canonical_text_serde {
    ($name:ident {
        expecting: $expecting:literal,
        invalid: $invalid:literal,
        parse: $parse:path $(,)?
    }) => {
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let visitor = CanonicalTextVisitor {
                    expecting: $expecting,
                    invalid: $invalid,
                    parse: $parse,
                };
                deserializer.deserialize_str(visitor)
            }
        }
    };
}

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

canonical_text_serde!(TableName {
    expecting: "a canonical schema-qualified table name such as `public.orders`",
    invalid: "table name",
    parse: parse_canonical_table_name,
});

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

canonical_text_serde!(TableQualifier {
    expecting: "a canonical table qualifier such as `orders` or `public.orders`",
    invalid: "table qualifier",
    parse: parse_canonical_table_qualifier,
});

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
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first == b'_') {
        return false;
    }
    bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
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
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch != '"' {
            out.push(ch);
            continue;
        }
        let after = rest.get(idx + 1..)?;
        if after.starts_with('"') {
            out.push('"');
            chars.next();
            continue;
        }
        return Some((out, after));
    }
    None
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
    let rest = rest.strip_prefix('.')?;
    let (second, tail) = parse_sql_ident(rest)?;
    if !tail.is_empty() {
        return None;
    }
    Some(TableQualifier::qualified(SchemaName::new(first), RelationName::new(second)))
}

#[cfg(test)]
mod tests {
    use std::fmt::{Debug, Display};

    use serde::de::DeserializeOwned;
    use serde::de::value::{Error, StrDeserializer};

    use super::{
        ColumnName, ColumnRef, LawName, RelationName, SchemaName, TableName, TableQualifier,
        parse_canonical_table_qualifier,
    };

    fn from_text<T: DeserializeOwned>(text: &str) -> Result<T, Error> {
        T::deserialize(StrDeserializer::<Error>::new(text))
    }

    fn qualifier(text: &str) -> TableQualifier {
        parse_canonical_table_qualifier(text).expect("canonical qualifier")
    }

    fn assert_round_trips<T>(cases: Vec<(T, &str)>, invalid: &[&str])
    where
        T: DeserializeOwned + Display + Debug + PartialEq,
    {
        for (value, expected) in cases {
            let rendered = value.to_string();
            assert_eq!(rendered, expected);
            assert_eq!(from_text::<T>(&rendered).expect("deserialize"), value);
        }
        for text in invalid {
            assert!(from_text::<T>(text).is_err(), "expected `{text}` to fail deserialization");
        }
    }

    #[test]
    fn string_names_expose_inner_text() {
        let schema = SchemaName::public();
        let relation = RelationName::new("orders");
        let column = ColumnName::new("customer_id");
        let law = LawName::new("preserves_sum");
        let cases = [
            (schema.as_str(), schema.as_ref(), schema.to_string(), "public"),
            (relation.as_str(), relation.as_ref(), relation.to_string(), "orders"),
            (column.as_str(), column.as_ref(), column.to_string(), "customer_id"),
            (law.as_str(), law.as_ref(), law.to_string(), "preserves_sum"),
        ];
        for (as_str, as_ref, display, expected) in cases {
            assert_eq!([as_str, as_ref, display.as_str()], [expected; 3]);
        }
    }

    #[test]
    fn table_name_formats_and_round_trips_canonically() {
        let cases = vec![
            (TableName::public("orders"), "public.orders"),
            (
                TableName::qualified("analytics", "int_binance_token_prices"),
                "analytics.int_binance_token_prices",
            ),
            (TableName::public("Orders"), r#"public."Orders""#),
            (TableName::qualified("MySchema", "Orders"), r#""MySchema"."Orders""#),
            (TableName::qualified("a.b", "c"), r#""a.b".c"#),
            (TableName::qualified("a", "b.c"), r#"a."b.c""#),
            (TableName::qualified(r#"a"b"#, r#"c""d"#), r#""a""b"."c""""d""#),
            (TableName::qualified("123", "with space"), r#""123"."with space""#),
            (TableName::qualified("", ""), r#"""."""#),
        ];
        let invalid = ["orders", "a.b.c", r#""unterminated.orders"#, "public.", ".orders"];
        assert_round_trips(cases, &invalid);
        assert_ne!(
            TableName::qualified("a.b", "c").to_string(),
            TableName::qualified("a", "b.c").to_string()
        );
    }

    #[test]
    fn table_qualifier_formats_and_round_trips_canonically() {
        let table = |schema, name| TableQualifier::from_table(&TableName::qualified(schema, name));
        let cases = vec![
            (TableQualifier::unqualified(RelationName::new("orders")), "orders"),
            (TableQualifier::unqualified(RelationName::new("a.b")), r#""a.b""#),
            (table("a", "b"), "a.b"),
            (table("a.b", "c"), r#""a.b".c"#),
            (table("a", "b.c"), r#"a."b.c""#),
        ];
        assert_round_trips(cases, &["", "a.b.c", r#""unterminated"#, "public.", ".orders"]);
    }

    #[test]
    fn table_qualifier_matches_scope_and_conflicts_like_postgresql() {
        let cases = [
            ("orders", "s1.orders", true, true),
            ("orders", "s2.orders", true, true),
            ("orders", "orders", true, true),
            ("s1.orders", "s1.orders", true, true),
            ("s1.orders", "s2.orders", false, false),
            ("s1.orders", "orders", false, true),
            ("s1", "s1.orders", false, false),
        ];
        for (reference, scope, matches, conflicts) in cases {
            let (reference, scope) = (qualifier(reference), qualifier(scope));
            assert_eq!(reference.matches_scope(&scope), matches, "{reference} in {scope}");
            assert_eq!(reference.conflicts_with(&scope), conflicts, "{reference} vs {scope}");
        }
    }

    #[test]
    fn column_ref_matches_respects_qualifier_and_name() {
        let cases = [
            ("id", None, "id", true),
            ("id", Some("s1.orders"), "id", true),
            ("id", Some("s1.orders"), "amount", false),
            ("orders.id", Some("s1.orders"), "id", true),
            ("orders.id", Some("s2.orders"), "id", true),
            ("orders.id", Some("orders"), "id", true),
            ("orders.id", None, "id", false),
            ("s1.orders.id", Some("s1.orders"), "id", true),
            ("s1.orders.id", Some("s2.orders"), "id", false),
            ("s1.orders.id", Some("orders"), "id", false),
            ("s1.orders.id", None, "id", false),
            ("public.orders.id", Some("public.orders"), "id", true),
            ("public.orders.id", Some("public.customers"), "id", false),
            ("id", Some("public.customers"), "id", true),
        ];
        for (reference, scope, column, expected) in cases {
            let column_ref = match reference.rsplit_once('.') {
                Some((table, name)) => {
                    ColumnRef::qualified(qualifier(table), ColumnName::new(name))
                }
                None => ColumnRef::unqualified(ColumnName::new(reference)),
            };
            let scope = scope.map(qualifier);
            let matches = column_ref.matches(scope.as_ref(), &ColumnName::new(column));
            assert_eq!(matches, expected, "{reference} against {scope:?}.{column}");
        }
    }
}
