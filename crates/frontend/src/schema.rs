use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::{self, Deserializer};
use sqlws_ir::{
    Catalog, Claim, Collation, ColumnDef, ColumnName, ColumnType, NumericTypmod,
    NumericTypmodError, RelationName, SchemaName, SqlType, TableName, TableSchema,
    VerificationBound, validate_catalog,
};
use sqlws_laws::Call;

use crate::axioms::{AxiomCall, bind_axioms};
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
    #[doc = "Uses the default session and bound.\n\n# Errors\nRejects invalid or empty catalogs."]
    pub fn from_catalog(catalog: Catalog) -> Result<Self, FrontendError> {
        let bound = verification_bound(None)?;
        Self::validated(catalog, SessionSettings::default(), OpaqueNulls::default(), bound)
    }

    #[doc = "Derives an independent schema. Omitted axiom schemas default to `public`.\n\n# Errors\nRejects invalid axioms."]
    pub fn with_axioms(&self, calls: &[Call]) -> Result<Self, FrontendError> {
        let mut derived = self.clone();
        derived.extend_axioms(calls)?;
        Ok(derived)
    }

    #[doc = "# Errors\nRejects invalid axioms and leaves the schema unchanged on failure."]
    pub fn extend_axioms(&mut self, calls: &[Call]) -> Result<&[Claim], FrontendError> {
        let first = self.axioms.len();
        self.axioms.extend(bind_axioms(calls, &self.catalog, &self.session)?);
        Ok(self.axioms.split_at(first).1)
    }

    fn validated(
        catalog: Catalog,
        session: SessionSettings,
        opaque_nulls: OpaqueNulls,
        default_max_bound: VerificationBound,
    ) -> Result<Self, FrontendError> {
        if catalog.tables.is_empty() {
            return Err(FrontendError::EmptyCatalog);
        }
        validate_catalog(&catalog).map_err(|source| FrontendError::Ir { source, span: None })?;
        Ok(Self { catalog, axioms: Vec::new(), default_max_bound, session, opaque_nulls })
    }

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

#[doc = "A table described by an ORM adapter. An omitted schema defaults to `public`."]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdapterTable {
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<AdapterColumn>,
}

#[doc = "A column whose `ty` is a `schema.toml` type name, such as `int` or `numeric(10,2)`."]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdapterColumn {
    pub name: String,
    pub ty: String,
    pub nullable: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSchema {
    max_bound: Option<usize>,
    session: Option<RawSession>,
    #[serde(default)]
    tables: Vec<RawTable>,
    #[serde(default)]
    axioms: Vec<AxiomCall>,
}

impl RawSchema {
    pub(crate) fn from_tables(
        tables: impl IntoIterator<Item = AdapterTable>,
        axioms: Vec<AxiomCall>,
    ) -> Result<Self, FrontendError> {
        let tables = tables.into_iter().map(RawTable::try_from).collect::<Result<_, _>>()?;
        Ok(Self { max_bound: None, session: None, tables, axioms })
    }

    pub(crate) fn build(self) -> Result<SchemaSpec, FrontendError> {
        let default_max_bound = verification_bound(self.max_bound)?;
        let (session, opaque_nulls) =
            self.session.map(RawSession::into_settings).unwrap_or_default();
        let catalog = build_catalog(self.tables, session.text_collation.collation())?;
        let calls: Vec<Call> = self.axioms.into_iter().map(|AxiomCall(call)| call).collect();
        let mut schema = SchemaSpec::validated(catalog, session, opaque_nulls, default_max_bound)?;
        schema.extend_axioms(&calls)?;
        Ok(schema)
    }
}

fn verification_bound(max_bound: Option<usize>) -> Result<VerificationBound, FrontendError> {
    let max_bound = max_bound.unwrap_or(DEFAULT_MAX_BOUND);
    VerificationBound::new(max_bound).ok_or(FrontendError::InvalidBound { max_bound, span: None })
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

impl TryFrom<AdapterTable> for RawTable {
    type Error = FrontendError;

    fn try_from(table: AdapterTable) -> Result<Self, Self::Error> {
        let schema = match table.schema {
            Some(schema) => SchemaName::new(check_identifier("schema name", schema)?),
            None => SchemaName::public(),
        };
        let name = RelationName::new(check_identifier("table name", table.name)?);
        let columns = table.columns.into_iter().map(RawColumn::try_from);
        Ok(Self { schema, name, columns: columns.collect::<Result<_, _>>()? })
    }
}

impl TryFrom<AdapterColumn> for RawColumn {
    type Error = FrontendError;

    fn try_from(AdapterColumn { name, ty, nullable }: AdapterColumn) -> Result<Self, Self::Error> {
        let name = ColumnName::new(check_identifier("column name", name)?);
        Ok(Self { name, ty: parse_column_type(&ty)?, nullable })
    }
}

#[derive(Debug)]
enum EntryError<'a> {
    EmptyName { kind: &'a str },
    NulInName { kind: &'a str },
    UnknownType { ty: &'a str },
    MalformedTypmod { ty: &'a str },
    InvalidTypmod { ty: &'a str, source: NumericTypmodError },
}

impl EntryError<'_> {
    fn into_serde<E: de::Error>(self) -> E {
        match self {
            Self::EmptyName { kind } => E::custom(format!("{kind} cannot be empty")),
            Self::NulInName { kind } => E::custom(format!("{kind} cannot contain a NUL byte")),
            Self::UnknownType { ty } => E::unknown_variant(ty, COLUMN_TYPE_NAMES),
            Self::MalformedTypmod { ty } => E::custom(format!(
                "invalid type \"{ty}\": expected \"numeric(p)\" or \"numeric(p,s)\" with an \
                 unsigned integer precision p and an integer scale s"
            )),
            Self::InvalidTypmod { ty, source } => {
                E::custom(format!("invalid type \"{ty}\": {source}"))
            }
        }
    }
}

impl From<EntryError<'_>> for FrontendError {
    fn from(error: EntryError<'_>) -> Self {
        let construct = match error {
            EntryError::EmptyName { kind } => format!("empty {kind}"),
            EntryError::NulInName { kind } => format!("{kind} with a NUL byte"),
            EntryError::UnknownType { ty } => {
                format!("column type `{ty}`, expected one of `{}`", COLUMN_TYPE_NAMES.join("`, `"))
            }
            EntryError::MalformedTypmod { ty } => format!(
                "column type `{ty}`, expected `numeric(p)` or `numeric(p,s)` with an unsigned \
                 integer precision p and an integer scale s"
            ),
            EntryError::InvalidTypmod { source, .. } => {
                return Self::InvalidNumeric { source: source.into(), span: None };
            }
        };
        Self::UnsupportedConstruct { construct, span: None }
    }
}

fn column_type<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ColumnType, D::Error> {
    named_column_type(&String::deserialize(deserializer)?)
}

pub(crate) fn named_column_type<E: de::Error>(raw: &str) -> Result<ColumnType, E> {
    parse_column_type(raw).map_err(EntryError::into_serde)
}

fn parse_column_type(ty: &str) -> Result<ColumnType, EntryError<'_>> {
    match ty {
        "int" => Ok(SqlType::Int.into()),
        "bool" => Ok(SqlType::Bool.into()),
        "text" => Ok(SqlType::Text.into()),
        "date" => Ok(SqlType::Date.into()),
        "timestamp" => Ok(SqlType::Timestamp.into()),
        "timestamptz" => Ok(SqlType::TimestampTz.into()),
        "numeric" => Ok(SqlType::Numeric.into()),
        "opaque" => Ok(SqlType::Opaque.into()),
        _ => parse_numeric_with_typmod(ty),
    }
}

fn parse_numeric_with_typmod(ty: &str) -> Result<ColumnType, EntryError<'_>> {
    let Some(modifiers) = ty.strip_prefix("numeric(").and_then(|rest| rest.strip_suffix(')'))
    else {
        return Err(EntryError::UnknownType { ty });
    };
    let (precision, scale) =
        parse_typmod_numbers(modifiers).ok_or(EntryError::MalformedTypmod { ty })?;
    let typmod = NumericTypmod::from_raw(precision, scale)
        .map_err(|source| EntryError::InvalidTypmod { ty, source })?;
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

pub(crate) fn validate_identifier<E: de::Error>(kind: &str, name: String) -> Result<String, E> {
    check_identifier(kind, name).map_err(EntryError::into_serde)
}

// PostgreSQL: Catalog identifiers cannot be empty or contain NUL.
fn check_identifier(kind: &str, name: String) -> Result<String, EntryError<'_>> {
    if name.is_empty() {
        return Err(EntryError::EmptyName { kind });
    }
    if name.contains('\0') {
        return Err(EntryError::NulInName { kind });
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
    raw.build()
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
