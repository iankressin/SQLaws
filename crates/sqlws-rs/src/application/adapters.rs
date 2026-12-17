use sqlws_frontend::{SchemaSpec, parse_schema_toml};

use super::{CheckError, Schema, Source, SqlNames, Verifier};

#[cfg(feature = "diesel")]
mod diesel;
#[cfg(feature = "sea-orm")]
mod sea_orm;
#[cfg(feature = "sqlx")]
mod sqlx;

#[cfg(feature = "diesel")]
pub use diesel::Diesel;
#[cfg(feature = "sea-orm")]
pub use sea_orm::SeaOrm;
#[cfg(feature = "sqlx")]
pub use sqlx::Sqlx;

pub trait SchemaSource<A> {
    type Inputs;
    const SOURCE: Source = Source::Adapter;

    #[doc = "# Errors\nReturns a diagnostic when the source cannot supply a valid schema."]
    fn load(self) -> Result<SchemaSpec, CheckError>;
}

impl<A, I> SchemaSource<A> for Schema<'_, I> {
    type Inputs = I;
    const SOURCE: Source = Source::Schema;

    fn load(self) -> Result<SchemaSpec, CheckError> {
        Ok(parse_schema_toml(self.toml)?)
    }
}

impl<A> SchemaSource<A> for &str {
    type Inputs = SqlNames;
    const SOURCE: Source = Source::Schema;

    fn load(self) -> Result<SchemaSpec, CheckError> {
        Ok(parse_schema_toml(self)?)
    }
}

#[cfg(any(feature = "diesel", feature = "sea-orm"))]
#[derive(Debug)]
pub struct NamedSchema<'a, T> {
    toml: &'a str,
    _names: T,
}

#[cfg(any(feature = "diesel", feature = "sea-orm"))]
impl<'a> Schema<'a> {
    #[must_use]
    pub fn with_names<T>(self, names: T) -> NamedSchema<'a, T> {
        NamedSchema { toml: self.toml, _names: names }
    }
}

impl Verifier {
    #[cfg(feature = "diesel")]
    #[doc = "# Errors\nReturns a diagnostic if Diesel declarations or the schema are invalid."]
    pub fn from_diesel<S: SchemaSource<Diesel>>(
        source: S,
    ) -> Result<Verifier<Diesel, S::Inputs>, CheckError> {
        Ok(Verifier::new(source.load()?, S::SOURCE))
    }

    #[cfg(feature = "sea-orm")]
    #[doc = "# Errors\nReturns a diagnostic if `SeaORM` entities or the schema are invalid."]
    pub fn from_sea_orm<S: SchemaSource<SeaOrm>>(
        source: S,
    ) -> Result<Verifier<SeaOrm, S::Inputs>, CheckError> {
        Ok(Verifier::new(source.load()?, S::SOURCE))
    }

    #[cfg(feature = "sqlx")]
    #[doc = "# Errors\nReturns a diagnostic if the supplied `SQLx` schema is invalid."]
    pub fn from_sqlx<S: SchemaSource<Sqlx>>(
        source: S,
    ) -> Result<Verifier<Sqlx, S::Inputs>, CheckError> {
        Ok(Verifier::new(source.load()?, S::SOURCE))
    }
}

#[cfg(any(feature = "diesel", feature = "sea-orm"))]
use native::{DeclaredTable, TableDef};

#[cfg(any(feature = "diesel", feature = "sea-orm"))]
mod native {
    use sqlws_ir::{Catalog, ColumnDef, ColumnName, TableName, TableSchema};

    use super::{CheckError, NamedSchema, SchemaSource, SchemaSpec, Source, parse_schema_toml};
    use crate::Table;
    use crate::axioms::{unique_by, unique_nulls_distinct};

    #[derive(Debug)]
    pub(super) struct TableDef {
        pub(super) table: TableName,
        pub(super) columns: Vec<ColumnDef>,
        pub(super) primary_key: Vec<ColumnName>,
        pub(super) unique: Vec<ColumnName>,
    }

    pub(super) trait DeclaredTable<A>: Table<A> {
        fn definition(self) -> Result<TableDef, CheckError>;
    }

    macro_rules! table_sources {
        ($($($table:ident $index:tt),+;)+) => {
            $(
                impl<Adapter, $($table: DeclaredTable<Adapter>),+> SchemaSource<Adapter>
                    for ($($table,)+)
                {
                    type Inputs = Adapter;

                    fn load(self) -> Result<SchemaSpec, CheckError> {
                        build_schema([$(self.$index.definition()?),+])
                    }
                }

                impl<Adapter, $($table: Table<Adapter>),+> SchemaSource<Adapter>
                    for NamedSchema<'_, ($($table,)+)>
                {
                    type Inputs = Adapter;
                    const SOURCE: Source = Source::Schema;

                    fn load(self) -> Result<SchemaSpec, CheckError> {
                        Ok(parse_schema_toml(self.toml)?)
                    }
                }
            )+
        };
    }

    table_sources! {
        A 0;
        A 0, B 1;
        A 0, B 1, C 2;
        A 0, B 1, C 2, D 3;
        A 0, B 1, C 2, D 3, E 4;
        A 0, B 1, C 2, D 3, E 4, F 5;
        A 0, B 1, C 2, D 3, E 4, F 5, G 6;
        A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7;
    }

    fn build_schema(tables: impl IntoIterator<Item = TableDef>) -> Result<SchemaSpec, CheckError> {
        let mut catalog = Catalog::default();
        let mut axioms = Vec::new();
        for TableDef { table, mut columns, primary_key, unique } in tables {
            for column in &mut columns {
                column.nullable &= !primary_key.contains(&column.name);
            }
            if !primary_key.is_empty() {
                axioms.push(
                    unique_by(table.clone(), primary_key.iter().map(ColumnName::as_str)).call,
                );
            }
            for column in &unique {
                axioms.push(unique_nulls_distinct(table.clone(), [column.as_str()]).call);
            }
            if catalog.tables.insert(table.clone(), TableSchema { columns }).is_some() {
                return Err(sqlws_frontend::FrontendError::DuplicateTableName(table).into());
            }
        }
        let mut schema = SchemaSpec::from_catalog(catalog)?;
        schema.extend_axioms(&axioms)?;
        Ok(schema)
    }
}
