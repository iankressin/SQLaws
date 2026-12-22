use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::{self, Deserializer};
use sqlws_ir::{
    Catalog, Claim, ColumnDef, ColumnName, ColumnType, NumericTypmod, NumericTypmodError,
    RelationName, SchemaName, SqlType, TableName, TableSchema, VerificationBound, validate_catalog,
};
use sqlws_laws::Call;

use crate::Dialect;
use crate::axioms::{AxiomCall, SchemaAxiom, bind_axioms};
use crate::dialects::Namespace;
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
    dialect: Dialect,
    catalog_name: Option<String>,
    pub(crate) default_schema: SchemaName,
    pub(crate) opaque_nulls: OpaqueNulls,
}

impl SchemaSpec {
    #[doc = "Uses the default session and bound.\n\n# Errors\nRejects invalid or empty catalogs."]
    pub fn from_catalog(catalog: Catalog) -> Result<Self, FrontendError> {
        let bound = verification_bound(None)?;
        Self::validated(catalog, ResolvedSession::default(), bound)
    }

    #[doc = "Derives an independent schema using the same dialect and schema defaults.\n\n# Errors\nRejects invalid axioms."]
    pub fn with_axioms(&self, calls: &[Call]) -> Result<Self, FrontendError> {
        let mut derived = self.clone();
        derived.extend_axioms(calls)?;
        Ok(derived)
    }

    #[doc = "# Errors\nRejects invalid axioms and leaves the schema unchanged on failure."]
    pub fn extend_axioms(&mut self, calls: &[Call]) -> Result<&[Claim], FrontendError> {
        let first = self.axioms.len();
        self.axioms.extend(bind_axioms(calls, self)?);
        Ok(self.axioms.split_at(first).1)
    }

    fn validated(
        catalog: Catalog,
        session: ResolvedSession,
        default_max_bound: VerificationBound,
    ) -> Result<Self, FrontendError> {
        if catalog.tables.is_empty() {
            return Err(FrontendError::EmptyCatalog);
        }
        validate_catalog(&catalog).map_err(|source| FrontendError::Ir { source, span: None })?;
        for column in catalog.tables.values().flat_map(|table| &table.columns) {
            session.dialect.validate_column(column.ty)?;
        }
        Ok(Self {
            catalog,
            axioms: Vec::new(),
            default_max_bound,
            session: session.settings,
            dialect: session.dialect,
            catalog_name: session.catalog_name,
            default_schema: session.default_schema,
            opaque_nulls: session.opaque_nulls,
        })
    }

    /// The dialect selected when this schema was built.
    #[must_use]
    pub const fn dialect(&self) -> Dialect {
        self.dialect
    }

    pub(crate) fn catalog_name(&self) -> Option<&str> {
        self.catalog_name.as_deref()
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
    #[serde(default)]
    session: ResolvedSession,
    #[serde(default)]
    tables: Vec<RawTable>,
    #[serde(default)]
    axioms: Vec<SchemaAxiom>,
}

impl RawSchema {
    pub(crate) fn from_tables(
        tables: impl IntoIterator<Item = AdapterTable>,
        axioms: Vec<AxiomCall>,
    ) -> Result<Self, FrontendError> {
        let tables = tables.into_iter().map(RawTable::try_from).collect::<Result<_, _>>()?;
        let axioms = axioms.into_iter().map(|AxiomCall(call)| SchemaAxiom(call)).collect();
        Ok(Self { max_bound: None, session: ResolvedSession::default(), tables, axioms })
    }

    pub(crate) fn build(self) -> Result<SchemaSpec, FrontendError> {
        let default_max_bound = verification_bound(self.max_bound)?;
        let catalog = build_catalog(self.tables, &self.session)?;
        let calls: Vec<Call> = self.axioms.into_iter().map(|SchemaAxiom(call)| call).collect();
        let mut schema = SchemaSpec::validated(catalog, self.session, default_max_bound)?;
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
    #[serde(default, deserialize_with = "schema_name")]
    schema: Option<SchemaName>,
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
        let schema = table
            .schema
            .map(|name| check_identifier("schema name", name).map(SchemaName::new))
            .transpose()?;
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

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawSession {
    dialect: Dialect,
    #[serde(deserialize_with = "catalog_name")]
    catalog: Option<String>,
    #[serde(deserialize_with = "schema_name")]
    schema: Option<SchemaName>,
    #[serde(deserialize_with = "time_zone")]
    time_zone: Option<SessionTimeZone>,
    #[serde(deserialize_with = "date_order")]
    date_order: Option<DateOrder>,
    #[serde(deserialize_with = "search_path")]
    search_path: Option<Vec<SchemaName>>,
    #[serde(deserialize_with = "present")]
    text_collation: Option<TextCollation>,
    #[serde(deserialize_with = "present")]
    opaque_nulls: Option<OpaqueNulls>,
}

#[derive(Debug)]
struct ResolvedSession {
    dialect: Dialect,
    catalog_name: Option<String>,
    default_schema: SchemaName,
    settings: SessionSettings,
    opaque_nulls: OpaqueNulls,
}

impl Default for ResolvedSession {
    fn default() -> Self {
        RawSession::default().into_search_path()
    }
}

impl<'de> Deserialize<'de> for ResolvedSession {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<RawSession>::deserialize(deserializer)?.unwrap_or_default();
        match raw.dialect.namespace() {
            Namespace::SearchPath => {
                if raw.catalog.is_some() {
                    return Err(raw.unsupported("catalog"));
                }
                if raw.schema.is_some() {
                    return Err(raw.unsupported("schema"));
                }
                Ok(raw.into_search_path())
            }
            Namespace::SingleCatalog => raw.into_single_catalog(),
        }
    }
}

impl RawSession {
    fn unsupported<E: de::Error>(&self, field: &str) -> E {
        E::custom(format!("dialect `{}` does not support [session].{field}", self.dialect.name()))
    }

    fn into_search_path(self) -> ResolvedSession {
        let settings = SessionSettings {
            time_zone: self.time_zone.unwrap_or_default(),
            date_order: self.date_order.unwrap_or_default(),
            text_collation: self.text_collation.unwrap_or_default(),
            search_path: self.search_path.unwrap_or_else(|| vec![SchemaName::public()]),
        };
        ResolvedSession {
            dialect: self.dialect,
            catalog_name: None,
            default_schema: SchemaName::public(),
            settings,
            opaque_nulls: self.opaque_nulls.unwrap_or_default(),
        }
    }

    fn into_single_catalog<E: de::Error>(self) -> Result<ResolvedSession, E> {
        let settings = [
            ("search_path", self.search_path.is_some()),
            ("time_zone", self.time_zone.is_some()),
            ("text_collation", self.text_collation.is_some()),
            ("date_order", self.date_order.is_some()),
            ("opaque_nulls", self.opaque_nulls.is_some()),
        ];
        if let Some((key, _)) = settings.into_iter().find(|(_, set)| *set) {
            return Err(self.unsupported(key));
        }
        let dialect = self.dialect;
        let missing =
            |key: &str| E::custom(format!("dialect `{}` requires [session].{key}", dialect.name()));
        let catalog = self.catalog.ok_or_else(|| missing("catalog"))?;
        let schema = self.schema.ok_or_else(|| missing("schema"))?;
        let schema = SchemaName::new(dialect.catalog_ident(schema.as_str()));
        Ok(ResolvedSession {
            dialect,
            catalog_name: Some(dialect.catalog_ident(&catalog)),
            default_schema: schema.clone(),
            settings: SessionSettings { search_path: vec![schema], ..SessionSettings::default() },
            opaque_nulls: OpaqueNulls::default(),
        })
    }
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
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

fn catalog_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    validate_identifier("catalog name", String::deserialize(deserializer)?).map(Some)
}

fn schema_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<SchemaName>, D::Error> {
    validate_identifier("schema name", String::deserialize(deserializer)?)
        .map(SchemaName::new)
        .map(Some)
}

fn relation_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<RelationName, D::Error> {
    validate_identifier("table name", String::deserialize(deserializer)?).map(RelationName::new)
}

fn column_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ColumnName, D::Error> {
    validate_identifier("column name", String::deserialize(deserializer)?).map(ColumnName::new)
}

fn search_path<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<SchemaName>>, D::Error> {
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
    Ok(Some(search_path))
}

// PostgreSQL: rejects an empty TimeZone setting and a zone name its time zone database lacks;
// any other text is a UTC offset or a zone name.
fn time_zone<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SessionTimeZone>, D::Error> {
    let setting = String::deserialize(deserializer)?;
    SessionTimeZone::from_setting(&setting).map(Some).ok_or_else(|| {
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

fn date_order<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<DateOrder>, D::Error> {
    let setting = String::deserialize(deserializer)?;
    DateOrder::from_setting(&setting).map(Some).ok_or_else(|| {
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
    session: &ResolvedSession,
) -> Result<Catalog, FrontendError> {
    let dialect = session.dialect;
    let collation = session.settings.text_collation.collation();
    let mut tables = BTreeMap::new();
    for RawTable { schema, name, columns } in raw_tables {
        let schema = schema.map_or_else(
            || session.default_schema.clone(),
            |name| SchemaName::new(dialect.catalog_ident(name.as_str())),
        );
        let name = RelationName::new(dialect.catalog_ident(name.as_str()));
        let table = TableName::new(schema, name);
        if tables.contains_key(&table) {
            return Err(FrontendError::DuplicateTableName(table));
        }
        let columns = columns
            .into_iter()
            .map(|RawColumn { name, mut ty, nullable }| {
                let name = ColumnName::new(dialect.catalog_ident(name.as_str()));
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
    use serde::de::value::Error;
    use sqlws_ir::SchemaName;

    use super::{RawSchema, RawSession, parse_schema_toml};
    use crate::error::FrontendError;
    use crate::span::TextSpan;
    use crate::temporal::TZDB_RELEASE;

    const SINGLE_CATALOG: &str = "catalog = 'store'\nschema = 'sales'";

    #[test]
    fn single_catalog_requires_both_names_and_rejects_explicit_settings_even_at_their_defaults() {
        for (input, missing) in [("catalog = 'store'", "schema"), ("schema = 'sales'", "catalog")] {
            let session: RawSession = toml::from_str(input).unwrap();
            let err = session.into_single_catalog::<Error>().unwrap_err();
            assert!(err.to_string().ends_with(&format!("requires [session].{missing}")), "{err}");
        }
        let settings = [
            ("search_path", "['public']"),
            ("search_path", "[]"),
            ("time_zone", "'UTC'"),
            ("date_order", "'MDY'"),
            ("text_collation", "'builtin_c_utf8'"),
            ("opaque_nulls", "'scalar'"),
        ];
        for (key, value) in settings {
            let input = format!("{SINGLE_CATALOG}\n{key} = {value}");
            let session: RawSession = toml::from_str(&input).unwrap();
            let err = session.into_single_catalog::<Error>().unwrap_err();
            assert!(
                err.to_string().ends_with(&format!("does not support [session].{key}")),
                "{err}"
            );
        }
    }

    fn sales_schema() -> super::SchemaSpec {
        let mut raw: RawSchema = toml::from_str(
            r"
tables = [
    { name = 'orders', columns = [{ name = 'buyer', type = 'int' }] },
    { name = 'users', columns = [{ name = 'id', type = 'int' }] },
    { schema = 'public', name = 'users', columns = [{ name = 'uid', type = 'int' }] },
]
[[axioms]]
kind = 'foreign_key'
child_table = 'orders'
child_column = 'buyer'
parent_table = 'users'
parent_column = 'id'
[[axioms]]
kind = 'unique'
schema = 'public'
table = 'users'
columns = ['uid']
",
        )
        .unwrap();
        let mut session: RawSession =
            toml::from_str("catalog = 'Store'\nschema = 'Sales'").unwrap();
        session.dialect = crate::dialects::BOUNDED;
        raw.session = session.into_single_catalog::<Error>().unwrap();
        raw.build().unwrap()
    }

    #[test]
    fn single_catalog_references_can_use_only_visible_parts_of_a_table_name() {
        let schema = sales_schema();
        for sql in [
            "SELECT store.sales.orders.buyer FROM store.sales.orders",
            "SELECT sales.orders.buyer FROM store.sales.orders",
            "SELECT store.sales.orders.* FROM store.sales.orders",
            "SELECT sales.orders.* FROM sales.orders",
            "SELECT orders.buyer FROM orders",
            "SELECT o.buyer FROM store.sales.orders o",
        ] {
            schema.lower_sql(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
        }
        for sql in [
            "SELECT store.sales.orders.buyer FROM sales.orders",
            "SELECT sales.orders.buyer FROM orders",
            "SELECT store.sales.orders.* FROM orders",
            "SELECT sales.orders.* FROM orders",
            "SELECT sales.orders.buyer FROM store.sales.orders o",
            "SELECT other.sales.orders.buyer FROM store.sales.orders",
            "SELECT other.sales.orders.* FROM store.sales.orders",
        ] {
            let error = schema.lower_sql(sql).expect_err(sql);
            assert!(error.span().is_some(), "{sql}: {error}");
        }
    }

    #[test]
    fn single_catalog_defaults_tables_and_both_sides_of_an_axiom_after_deserialization() {
        let schema = sales_schema();
        assert_eq!(schema.catalog_name(), Some("store"));
        let query = "SELECT buyer FROM store.sales.orders";
        for law in [
            "preserves_count(STORE.sales.orders)",
            "preserves_sum(store.sales.orders.buyer -> buyer)",
        ] {
            let sql = format!("-- @law {law}\n{query}");
            crate::prepare_query(&sql, &schema, None).unwrap();
            let error = schema
                .parse_sql_directives(
                    &sql.replacen("store.", "other.", 1).replacen("STORE.", "other.", 1),
                )
                .unwrap_err();
            assert!(error.to_string().contains("cross-catalog"), "{error}");
        }
        assert_eq!(schema.session().search_path, [SchemaName::new("sales")]);
        let labels: Vec<_> =
            schema.axioms().iter().map(|claim| claim.label.text.as_str()).collect();
        assert_eq!(
            labels,
            ["foreign_key(sales.orders.buyer -> sales.users.id)", "unique(public.users.uid)"]
        );
    }

    #[test]
    fn only_dialects_allowing_reserved_column_aliases_accept_them_unquoted() {
        let sql = "SELECT buyer AS table FROM orders";
        let err = sales_schema().lower_sql(sql).unwrap_err();
        assert_eq!(err.span(), Some(TextSpan { offset: 16, len: 5 }));
        sales_schema().lower_sql(r#"SELECT buyer AS "table" FROM orders"#).unwrap();
        let schema =
            parse_schema_toml("tables = [{name='orders', columns=[{name='buyer', type='int'}]}]")
                .unwrap();
        schema.lower_sql(sql).unwrap();
    }

    #[test]
    fn bounded_decimal_parameters_keep_the_scale_of_their_binding() {
        use crate::application::{ApplicationQuery, ParameterSpec};
        use sqlws_ir::{Literal, NumericTypmod, SqlType};

        let schema = sales_schema();
        let laws =
            [crate::parse_sql_directives("-- @law not_null(x)").unwrap().laws[0].call.clone()];
        let params = [ParameterSpec {
            position: std::num::NonZeroUsize::MIN,
            name: None,
            ty: Some(SqlType::Numeric),
            nullable: None,
            fixed: Some(Literal::Text("0.00".into())),
        }];
        let query = |sql: &str| ApplicationQuery::parse_with_params(sql, &schema, &laws, &params);
        let app = query("SELECT ? AS x FROM orders").unwrap();
        assert_eq!(
            app.output_schema().unwrap().columns[0].ty.typmod,
            Some(NumericTypmod::new(2, 2).unwrap())
        );
        for expr in ["99999. = ?", "? = 99999.", "0. IN (99999., ?)", "0. BETWEEN ? AND 99999."] {
            let sql = format!("SELECT {expr} AS x FROM orders");
            let error = query(&sql).expect_err(&sql);
            assert!(error.span().is_some(), "{sql}: {error}");
        }
        query("SELECT 999. = ? AS x FROM orders").unwrap();
    }

    fn bounded_schema() -> super::SchemaSpec {
        let mut raw: RawSchema = toml::from_str(
            "tables = [{name='t', columns=[{name='i', type='int'}, {name='d', type='numeric(5,2)'}, {name='e', type='numeric(5,4)'}, {name='b', type='bool'}]}]"
        ).unwrap();
        raw.session.dialect = crate::dialects::BOUNDED;
        raw.build().unwrap()
    }

    #[test]
    fn bounded_literals_and_comparisons_keep_their_declared_domains() {
        let schema = bounded_schema();
        for expression in [
            "128",
            "-129",
            "9223372036854775808",
            "1234.56",
            "1.00000",
            "1e2",
            "NULL",
            "COALESCE(NULL, NULL)",
            "NULL IN (i, b)",
            "MIN(d) = MAX(e)",
            "MIN(d) BETWEEN MAX(d) AND MAX(e)",
            "d = CAST(0 AS DECIMAL(4,4))",
            "d = 0.0000",
            "CAST(1.234 AS DECIMAL(5,2))",
            "d = i",
            "0.0 IN (99., CAST(0.1 AS DECIMAL(5,4)))",
            "0.0 BETWEEN CAST(-0.1 AS DECIMAL(5,4)) AND 99.",
            "0.0 IN (CAST(0.1 AS DECIMAL(5,4)), d)",
            "0.0 BETWEEN CAST(-0.1 AS DECIMAL(5,4)) AND d",
            "0. = CAST(0.1 AS DECIMAL(5,5))",
            "CAST(0 AS DECIMAL(5,5))",
        ] {
            let sql = format!("SELECT {expression} AS x FROM t");
            let err = schema.lower_sql(&sql).expect_err(&sql);
            assert!(err.span().is_some(), "{sql}: {err}");
        }
        for expression in [
            "-128",
            "127",
            "999.99",
            "-999.99",
            "MIN(d) = MAX(d)",
            "d = CAST(0 AS DECIMAL(5,2))",
            "d = 1.20",
            "d = 0",
            "2.50 = 0.00",
            "0.00 = 2.50",
            "2.50 IN (0.00, 2.50)",
            "0.0 BETWEEN 0.001 AND 9.0",
            "CAST(0.0 AS DECIMAL(5,5))",
            "CAST('0' AS DECIMAL(5,5))",
            "CAST(NULL AS DECIMAL(5,5))",
        ] {
            let sql = format!("SELECT {expression} AS x FROM t");
            schema.lower_sql(&sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
        }
    }

    #[test]
    fn bounded_decimal_outputs_keep_precision_and_scale() {
        let schema = bounded_schema();
        for (expr, precision, scale) in [
            ("1.20", 3, 2),
            ("-0.10", 2, 2),
            ("MIN(d)", 5, 2),
            ("MAX(e)", 5, 4),
            ("CAST(1 AS DECIMAL(5,3))", 5, 3),
        ] {
            let sql = format!("SELECT {expr} AS x FROM t");
            let lowered = schema.lower_sql(&sql).unwrap();
            let ty = lowered.output_schema.columns[0].ty;
            assert_eq!(
                ty.typmod,
                Some(sqlws_ir::NumericTypmod::new(precision, scale).unwrap()),
                "{sql}"
            );
        }
    }

    fn nulls(plan: &sqlws_ir::RelationalExpression) -> Vec<sqlws_ir::NullPlacement> {
        plan.nodes()
            .into_iter()
            .filter_map(|node| {
                let sqlws_ir::RelationalExpression::Limit { limit, .. } = node else {
                    return None;
                };
                Some(limit.keys.first().unwrap().nulls)
            })
            .collect()
    }

    #[test]
    fn one_ordering_override_reaches_plans_descriptors_references_and_applications() {
        use crate::application::ApplicationQuery;
        use crate::{parse_sql_directives, prepare_query_with_loader};
        use sqlws_ir::NullPlacement;

        let mut raw: RawSchema =
            toml::from_str("tables = [{name='t', columns=[{name='n', type='int'}]}]").unwrap();
        raw.session.dialect = crate::dialects::EXAMPLE;
        let schema = raw.build().unwrap();
        let query = "SELECT n FROM t ORDER BY n DESC LIMIT 1";
        assert_eq!(nulls(&schema.lower_sql(query).unwrap().plan), [NullPlacement::Last]);
        let explicit = "SELECT n FROM t ORDER BY n DESC NULLS FIRST LIMIT 1";
        assert_eq!(nulls(&schema.lower_sql(explicit).unwrap().plan), [NullPlacement::First]);
        for law in ["not_null(n)", "returns(n int)", "same_as(\"other.sql\")"] {
            let sql = format!("-- @law {law}\n{query}");
            let load = |_: &str| Ok(query.to_owned());
            let prepared = prepare_query_with_loader(&sql, &schema, None, load).unwrap();
            assert_eq!(nulls(&prepared.plan), [NullPlacement::Last]);
            if law.starts_with("same_as") {
                let placements: Vec<_> = prepared
                    .spec
                    .laws
                    .iter()
                    .flat_map(|claim| &claim.probes)
                    .flat_map(|probe| nulls(&probe.rows))
                    .collect();
                assert!(
                    placements.len() >= 2 && placements.iter().all(|p| *p == NullPlacement::Last)
                );
            }
            let calls: Vec<_> =
                parse_sql_directives(&sql).unwrap().laws.into_iter().map(|l| l.call).collect();
            let app = ApplicationQuery::parse(query, &schema, &calls).unwrap();
            let application = app.bind_with_loader(None, load).unwrap();
            assert_eq!(nulls(&application.plan), [NullPlacement::Last]);
            assert_eq!(application.output_schema, prepared.output_schema);
        }
    }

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
