use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, Visitor};
use sqlws_ir::{
    Catalog, Claim, Collation, ColumnDef, ColumnName, ColumnType, NumericTypmod, RelationName,
    SchemaName, SqlType, TableName, TableSchema, VerificationBound, validate_catalog,
};
use sqlws_laws::Call;

use crate::axioms::{axiom_call, bind_axioms};
use crate::error::FrontendError;
use crate::span::from_byte_range;
use crate::temporal::{DateOrder, SessionSettings, SessionTimeZone, TZDB_RELEASE, TextCollation};

const DEFAULT_MAX_BOUND: usize = 3;

const COLUMN_TYPE_NAMES: &[&str] =
    &["int", "bool", "text", "date", "timestamp", "timestamptz", "numeric", "opaque"];

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OpaqueNulls {
    #[default]
    #[serde(skip)]
    Unconfirmed,
    Scalar,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaSpec {
    catalog: Catalog,
    axioms: Vec<Claim>,
    default_max_bound: VerificationBound,
    session: SessionSettings,
    pub(crate) opaque_nulls: OpaqueNulls,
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
    session: Option<RawSession>,
    #[serde(default)]
    tables: Vec<RawTable>,
    #[serde(default)]
    axioms: Vec<RawAxiom>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    #[serde(default = "SchemaName::public", deserialize_with = "schema_name")]
    schema: SchemaName,
    #[serde(deserialize_with = "relation_name")]
    name: RelationName,
    columns: Vec<RawColumn>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawColumn {
    #[serde(deserialize_with = "column_name")]
    name: ColumnName,
    #[serde(rename = "type", deserialize_with = "column_type")]
    ty: ColumnType,
    #[serde(default = "default_nullable")]
    nullable: bool,
}

fn column_type<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ColumnType, D::Error> {
    let raw = String::deserialize(deserializer)?;
    match raw.as_str() {
        "int" => Ok(SqlType::Int.into()),
        "bool" => Ok(SqlType::Bool.into()),
        "text" => Ok(SqlType::Text.into()),
        "date" => Ok(SqlType::Date.into()),
        "timestamp" => Ok(SqlType::Timestamp.into()),
        "timestamptz" => Ok(SqlType::TimestampTz.into()),
        "numeric" => Ok(SqlType::Numeric.into()),
        "opaque" => Ok(SqlType::Opaque.into()),
        _ => parse_numeric_with_typmod(&raw),
    }
}

fn parse_numeric_with_typmod<E: de::Error>(raw: &str) -> Result<ColumnType, E> {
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
    Ok(ColumnType::numeric(Some(typmod)))
}

// PostgreSQL: numeric(p) means numeric(p,0); the scale may be negative.
fn parse_typmod_numbers(modifiers: &str) -> Option<(u64, i64)> {
    let (precision, scale) = modifiers.split_once(',').unwrap_or((modifiers, "0"));
    let precision = precision.trim_ascii();
    let scale = scale.trim_ascii();
    if !is_ascii_digits(precision) || !is_ascii_digits(scale.strip_prefix('-').unwrap_or(scale)) {
        return None;
    }
    Some((precision.parse().ok()?, scale.parse().ok()?))
}

fn is_ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSession {
    #[serde(default, deserialize_with = "time_zone")]
    time_zone: SessionTimeZone,
    #[serde(default, deserialize_with = "date_order")]
    date_order: DateOrder,
    #[serde(default = "default_search_path", deserialize_with = "search_path")]
    search_path: Vec<SchemaName>,
    #[serde(default)]
    text_collation: TextCollation,
    #[serde(default)]
    opaque_nulls: OpaqueNulls,
}

impl RawSession {
    fn into_settings(self) -> (SessionSettings, OpaqueNulls) {
        let Self { time_zone, date_order, search_path, text_collation, opaque_nulls } = self;
        (SessionSettings { time_zone, date_order, search_path, text_collation }, opaque_nulls)
    }
}

fn default_search_path() -> Vec<SchemaName> {
    vec![SchemaName::public()]
}

// PostgreSQL: rejects zero-length and NUL-containing catalog identifiers.
pub(crate) fn validate_identifier<E: de::Error>(kind: &str, name: String) -> Result<String, E> {
    if name.is_empty() {
        return Err(E::custom(format!("{kind} cannot be empty")));
    }
    if name.contains('\0') {
        return Err(E::custom(format!("{kind} cannot contain a NUL byte")));
    }
    Ok(name)
}

fn schema_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SchemaName, D::Error> {
    validate_identifier("schema name", String::deserialize(deserializer)?).map(SchemaName::new)
}

fn relation_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<RelationName, D::Error> {
    validate_identifier("table name", String::deserialize(deserializer)?).map(RelationName::new)
}

fn column_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ColumnName, D::Error> {
    validate_identifier("column name", String::deserialize(deserializer)?).map(ColumnName::new)
}

fn search_path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<SchemaName>, D::Error> {
    let entries = Vec::<String>::deserialize(deserializer)?;
    let mut search_path = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry == "$user" {
            return Err(de::Error::custom(
                "invalid search_path entry \"$user\": \"$user\" depends on the connected database \
                 role and cannot be resolved statically; list concrete schema names instead",
            ));
        }
        search_path.push(SchemaName::new(validate_identifier("search_path schema name", entry)?));
    }
    Ok(search_path)
}

// PostgreSQL: rejects an empty TimeZone setting and a zone name its time zone database lacks;
// any other text is a UTC offset or a zone name.
fn time_zone<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SessionTimeZone, D::Error> {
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

fn date_order<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DateOrder, D::Error> {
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

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut table = toml::Table::new();
        while let Some((key, value)) = map.next_entry()? {
            table.insert(key, value);
        }
        Ok(table)
    }
}

impl<'de> Deserialize<'de> for RawAxiom {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let table = deserializer.deserialize_map(AxiomTableVisitor)?;
        axiom_call(table).map(Self)
    }
}

// SQL: column nullability defaults to true unless NOT NULL is declared.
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
    let (session, opaque_nulls) = raw.session.map(RawSession::into_settings).unwrap_or_default();
    let catalog = build_catalog(raw.tables, session.text_collation.collation())?;
    validate_catalog(&catalog).map_err(|source| FrontendError::Ir { source, span: None })?;
    let calls: Vec<Call> = raw.axioms.into_iter().map(|RawAxiom(call)| call).collect();
    let axioms = bind_axioms(&calls, &catalog, &session)?;
    Ok(SchemaSpec { catalog, axioms, default_max_bound, session, opaque_nulls })
}

// PostgreSQL: Every text column takes the session's collation, as PostgreSQL columns take the database default.
fn build_catalog(
    raw_tables: Vec<RawTable>,
    collation: Option<Collation>,
) -> Result<Catalog, FrontendError> {
    let mut tables = BTreeMap::new();
    for RawTable { schema, name, columns } in raw_tables {
        let table = TableName::new(schema, name);
        if tables.contains_key(&table) {
            return Err(FrontendError::DuplicateTableName(table));
        }
        let columns = columns
            .into_iter()
            .map(|RawColumn { name, mut ty, nullable }| {
                if ty.sql == SqlType::Text {
                    ty.collation = collation;
                }
                ColumnDef { name, ty, nullable }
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
    fn unknown_time_zone_names_name_the_tzdb_release() {
        let toml = "[session]\ntime_zone = \"Europe/Atlantis\"\n\
                    [[tables]]\nname = \"t\"\ncolumns = [{ name = \"id\", type = \"int\" }]";
        let message = format!(
            "invalid time_zone \"Europe/Atlantis\": unknown time zone name; sqlws knows the \
             zones of the IANA time zone database release {TZDB_RELEASE}"
        );
        let span = Some(TextSpan { offset: 22, len: 17 });
        assert_eq!(parse_schema_toml(toml), Err(FrontendError::TomlParse { message, span }));
    }
}
