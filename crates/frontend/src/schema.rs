use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, Visitor};
use sqlws_ir::{
    Catalog, Claim, ColumnDef, ColumnName, NumericTypmod, RelationName, SchemaName, SqlType,
    TableName, TableSchema, VerificationBound, validate_catalog,
};
use sqlws_laws::Call;

use crate::axioms::{axiom_call, bind_axioms};
use crate::error::FrontendError;
use crate::span::from_byte_range;
use crate::temporal::{DateOrder, SessionSettings, SessionTimeZone, TZDB_RELEASE, TextCollation};

const DEFAULT_MAX_BOUND: usize = 3;

const COLUMN_TYPE_NAMES: &[&str] =
    &["int", "bool", "text", "date", "timestamp", "timestamptz", "numeric", "opaque"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaSpec {
    catalog: Catalog,
    axioms: Vec<Claim>,
    default_max_bound: VerificationBound,
    session: SessionSettings,
}

impl SchemaSpec {
    #[must_use]
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    #[must_use]
    pub fn axioms(&self) -> &[Claim] {
        &self.axioms
    }

    #[must_use]
    pub const fn default_max_bound(&self) -> VerificationBound {
        self.default_max_bound
    }

    /// The `[session]` settings every date/time literal in a query is read under.
    #[must_use]
    pub const fn session(&self) -> &SessionSettings {
        &self.session
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSchema {
    max_bound: Option<usize>,
    #[serde(default)]
    session: RawSession,
    #[serde(default)]
    tables: Vec<RawTable>,
    #[serde(default)]
    axioms: Vec<RawAxiom>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    #[serde(default = "SchemaName::public", deserialize_with = "deserialize_schema_name")]
    schema: SchemaName,
    #[serde(deserialize_with = "deserialize_relation_name")]
    name: RelationName,
    columns: Vec<RawColumn>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawColumn {
    #[serde(deserialize_with = "deserialize_column_name")]
    name: ColumnName,
    #[serde(rename = "type", deserialize_with = "deserialize_column_type")]
    ty: ColumnType,
    #[serde(default = "default_nullable")]
    nullable: bool,
}

#[derive(Debug)]
struct ColumnType {
    ty: SqlType,
    numeric_typmod: Option<NumericTypmod>,
}

impl ColumnType {
    const fn plain(ty: SqlType) -> Self {
        Self { ty, numeric_typmod: None }
    }

    fn parse<E: de::Error>(raw: &str) -> Result<Self, E> {
        match raw {
            "int" => Ok(Self::plain(SqlType::Int)),
            "bool" => Ok(Self::plain(SqlType::Bool)),
            "text" => Ok(Self::plain(SqlType::Text)),
            "date" => Ok(Self::plain(SqlType::Date)),
            "timestamp" => Ok(Self::plain(SqlType::Timestamp)),
            "timestamptz" => Ok(Self::plain(SqlType::TimestampTz)),
            "numeric" => Ok(Self::plain(SqlType::Numeric)),
            "opaque" => Ok(Self::plain(SqlType::Opaque)),
            _ => Self::parse_numeric_with_typmod(raw),
        }
    }

    fn parse_numeric_with_typmod<E: de::Error>(raw: &str) -> Result<Self, E> {
        let Some(modifiers) = raw.strip_prefix("numeric(").and_then(|rest| rest.strip_suffix(')'))
        else {
            return Err(E::unknown_variant(raw, COLUMN_TYPE_NAMES));
        };
        let Some((precision, scale)) = parse_typmod_numbers(modifiers) else {
            return Err(E::custom(format!(
                "invalid type \"{raw}\": expected \"numeric(p)\" or \"numeric(p,s)\" with an \
                 unsigned integer precision p and an integer scale s"
            )));
        };
        let typmod = NumericTypmod::from_raw(precision, scale)
            .map_err(|err| E::custom(format!("invalid type \"{raw}\": {err}")))?;
        Ok(Self { ty: SqlType::Numeric, numeric_typmod: Some(typmod) })
    }
}

fn deserialize_column_type<'de, D>(deserializer: D) -> Result<ColumnType, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    ColumnType::parse(&raw)
}

// PostgreSQL's numeric(p) means numeric(p,0); the scale may be negative.
fn parse_typmod_numbers(modifiers: &str) -> Option<(u64, i64)> {
    let Some((precision, scale)) = modifiers.split_once(',') else {
        return Some((parse_unsigned(modifiers)?, 0));
    };
    let scale = trim_ascii_whitespace(scale);
    if !is_ascii_digits(scale.strip_prefix('-').unwrap_or(scale)) {
        return None;
    }
    Some((parse_unsigned(precision)?, scale.parse().ok()?))
}

fn trim_ascii_whitespace(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_ascii_whitespace())
}

fn parse_unsigned(text: &str) -> Option<u64> {
    let digits = trim_ascii_whitespace(text);
    if !is_ascii_digits(digits) {
        return None;
    }
    digits.parse().ok()
}

fn is_ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSession {
    #[serde(default, deserialize_with = "deserialize_time_zone")]
    time_zone: SessionTimeZone,
    #[serde(default, deserialize_with = "deserialize_date_order")]
    date_order: DateOrder,
    #[serde(default = "default_search_path", deserialize_with = "deserialize_search_path")]
    search_path: Vec<SchemaName>,
    #[serde(default)]
    text_collation: TextCollation,
}

impl Default for RawSession {
    fn default() -> Self {
        Self {
            time_zone: SessionTimeZone::default(),
            date_order: DateOrder::default(),
            search_path: default_search_path(),
            text_collation: TextCollation::default(),
        }
    }
}

impl From<RawSession> for SessionSettings {
    fn from(RawSession { time_zone, date_order, search_path, text_collation }: RawSession) -> Self {
        Self { time_zone, date_order, search_path, text_collation }
    }
}

fn default_search_path() -> Vec<SchemaName> {
    vec![SchemaName::public()]
}

// PostgreSQL rejects zero-length and NUL-containing catalog identifiers.
pub(crate) fn validate_identifier<E: de::Error>(kind: &str, value: &str) -> Result<(), E> {
    if value.is_empty() {
        return Err(E::custom(format!("{kind} cannot be empty")));
    }
    if value.contains('\0') {
        return Err(E::custom(format!("{kind} cannot contain a NUL byte")));
    }
    Ok(())
}

fn deserialize_schema_name<'de, D>(deserializer: D) -> Result<SchemaName, D::Error>
where
    D: Deserializer<'de>,
{
    let name = String::deserialize(deserializer)?;
    validate_identifier("schema name", &name)?;
    Ok(SchemaName::new(name))
}

fn deserialize_relation_name<'de, D>(deserializer: D) -> Result<RelationName, D::Error>
where
    D: Deserializer<'de>,
{
    let name = String::deserialize(deserializer)?;
    validate_identifier("table name", &name)?;
    Ok(RelationName::new(name))
}

fn deserialize_column_name<'de, D>(deserializer: D) -> Result<ColumnName, D::Error>
where
    D: Deserializer<'de>,
{
    let name = String::deserialize(deserializer)?;
    validate_identifier("column name", &name)?;
    Ok(ColumnName::new(name))
}

fn deserialize_search_path<'de, D>(deserializer: D) -> Result<Vec<SchemaName>, D::Error>
where
    D: Deserializer<'de>,
{
    let entries = Vec::<String>::deserialize(deserializer)?;
    let mut search_path = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry == "$user" {
            return Err(de::Error::custom(
                "invalid search_path entry \"$user\": \"$user\" depends on the connected database \
                 role and cannot be resolved statically; list concrete schema names instead",
            ));
        }
        validate_identifier("search_path schema name", &entry)?;
        search_path.push(SchemaName::new(entry));
    }
    Ok(search_path)
}

// PostgreSQL rejects an empty TimeZone setting and a zone name its time zone database lacks;
// any other text is a UTC offset or a zone name.
fn deserialize_time_zone<'de, D>(deserializer: D) -> Result<SessionTimeZone, D::Error>
where
    D: Deserializer<'de>,
{
    let setting = String::deserialize(deserializer)?;
    SessionTimeZone::from_setting(&setting).ok_or_else(|| {
        let trimmed = setting.trim();
        if trimmed.is_empty() || trimmed.starts_with(['+', '-']) {
            return de::Error::custom(format!(
                "invalid time_zone \"{setting}\": expected \"UTC\", a UTC offset such as \"+05:30\", or a time zone name"
            ));
        }
        de::Error::custom(format!(
            "invalid time_zone \"{setting}\": unknown time zone name; sqlws knows the zones of the IANA time zone database release {TZDB_RELEASE}"
        ))
    })
}

fn deserialize_date_order<'de, D>(deserializer: D) -> Result<DateOrder, D::Error>
where
    D: Deserializer<'de>,
{
    let setting = String::deserialize(deserializer)?;
    DateOrder::from_setting(&setting).ok_or_else(|| {
        de::Error::custom(format!(
            "invalid date_order \"{setting}\": expected \"MDY\", \"DMY\" or \"YMD\""
        ))
    })
}

#[derive(Debug)]
struct RawAxiom(Call);

struct AxiomTableVisitor;

impl<'de> Visitor<'de> for AxiomTableVisitor {
    type Value = toml::Table;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an axiom table")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut table = toml::Table::new();
        while let Some((key, value)) = map.next_entry()? {
            table.insert(key, value);
        }
        Ok(table)
    }
}

impl<'de> Deserialize<'de> for RawAxiom {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let table = deserializer.deserialize_map(AxiomTableVisitor)?;
        axiom_call(table).map(Self)
    }
}

// SQL column nullability defaults to true unless NOT NULL is declared.
fn default_nullable() -> bool {
    true
}

/// Parses and validates a TOML schema specification into a [`SchemaSpec`].
///
/// # Errors
/// Returns [`FrontendError`] if TOML parsing fails (including an invalid `[session]` setting),
/// `max_bound` is `0`, no tables are declared, duplicate table names appear, catalog IR validation
/// fails, or an axiom does not bind at its table through the law registry.
pub fn parse_schema_toml(input: &str) -> Result<SchemaSpec, FrontendError> {
    let raw: RawSchema = toml::from_str(input).map_err(|err| FrontendError::TomlParse {
        message: err.message().to_owned(),
        span: err.span().map(from_byte_range),
    })?;
    let raw_bound = raw.max_bound.unwrap_or(DEFAULT_MAX_BOUND);
    let default_max_bound = VerificationBound::new(raw_bound)
        .ok_or(FrontendError::InvalidBound { max_bound: raw_bound, span: None })?;
    if raw.tables.is_empty() {
        return Err(FrontendError::EmptyCatalog);
    }
    let catalog = build_catalog(raw.tables)?;
    validate_catalog(&catalog).map_err(|source| FrontendError::Ir { source, span: None })?;
    let session = raw.session.into();
    let calls: Vec<Call> = raw.axioms.into_iter().map(|RawAxiom(call)| call).collect();
    let axioms = bind_axioms(&calls, &catalog, &session)?;
    Ok(SchemaSpec { catalog, axioms, default_max_bound, session })
}

fn build_catalog(raw_tables: Vec<RawTable>) -> Result<Catalog, FrontendError> {
    let mut tables = BTreeMap::new();
    for RawTable { schema, name, columns } in raw_tables {
        let table = TableName::new(schema, name);
        if tables.contains_key(&table) {
            return Err(FrontendError::DuplicateTableName(table));
        }
        let columns =
            columns
                .into_iter()
                .map(|RawColumn { name, ty: ColumnType { ty, numeric_typmod }, nullable }| {
                    ColumnDef { name, ty, nullable, numeric_typmod }
                })
                .collect();
        tables.insert(table, TableSchema { columns });
    }
    Ok(Catalog { tables })
}

#[cfg(test)]
mod tests {
    use super::parse_schema_toml;
    use crate::error::FrontendError;
    use crate::span::TextSpan;
    use crate::temporal::TZDB_RELEASE;

    #[test]
    fn unknown_time_zone_names_report_the_bundled_tzdb_release() {
        let toml = "[session]\n\
                    time_zone = \"Europe/Atlantis\"\n\
                    [[tables]]\n\
                    name = \"t\"\n\
                    columns = [{ name = \"id\", type = \"int\" }]";
        let err = parse_schema_toml(toml).expect_err("unknown zone name");
        let FrontendError::TomlParse { message, span } = err else {
            panic!("expected TomlParse, got {err:?}");
        };
        assert_eq!(
            message,
            format!(
                "invalid time_zone \"Europe/Atlantis\": unknown time zone name; sqlws knows the \
                 zones of the IANA time zone database release {TZDB_RELEASE}"
            )
        );
        assert_eq!(span, Some(TextSpan { offset: 22, len: 17 }));
    }

    #[test]
    fn array_form_axiom_reports_user_facing_table_error_without_rust_names() {
        let toml = "axioms = [[\"unique\", \"t\"]]\n\
                    [[tables]]\n\
                    name = \"t\"\n\
                    columns = [{ name = \"id\", type = \"int\" }]";
        let err = parse_schema_toml(toml).expect_err("array-form axiom should fail");
        let FrontendError::TomlParse { message, span } = err else {
            panic!("expected TomlParse, got {err:?}");
        };
        assert!(!message.contains("RawAxiom"), "leaked internal Rust type in `{message}`");
        assert!(
            message.contains("expected an axiom table"),
            "expected user-facing axiom table error, got `{message}`"
        );
        assert_eq!(span, Some(TextSpan { offset: 10, len: 15 }));
    }
}
