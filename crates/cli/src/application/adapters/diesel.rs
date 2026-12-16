use diesel::expression::Expression;
use diesel::pg::{Pg, PgMetadataLookup, PgQueryBuilder, PgTypeMetadata};
use diesel::query_builder::{AsQuery, QueryBuilder, QueryFragment};
use diesel::query_source::{Column, NamedTable};
use diesel::sql_types::{self, HasSqlType, is_nullable};
use sqlws_ir::{ColumnDef, TableName};

use super::{DeclaredTable, TableDef};
use crate::{
    CheckError, ColumnName, InputColumn, RelationName, SchemaName, SqlType, Statement, Table,
    UnmappedQuery,
};

#[derive(Debug, Clone, Copy)]
pub struct Diesel;

impl<T: NamedTable> Table<Diesel> for T {
    fn relation(self) -> (Option<SchemaName>, RelationName) {
        (self.schema().map(SchemaName::new), RelationName::new(self.table()))
    }
}

impl<T: NamedTable, C: Column<Table = T>> InputColumn<Diesel, T> for C {
    fn name(self) -> ColumnName {
        ColumnName::new(C::NAME)
    }
}

impl<Q> UnmappedQuery<Diesel> for Q
where
    Q: AsQuery,
    Q::Query: QueryFragment<Pg>,
{
    const POSITIONAL: bool = true;

    fn render_unmapped(self) -> Result<Statement, CheckError> {
        render(&self.as_query()).map(Statement::new)
    }
}

fn render(fragment: &impl QueryFragment<Pg>) -> Result<String, CheckError> {
    let mut sql = PgQueryBuilder::new();
    fragment.to_sql(&mut sql, &Pg).map_err(|error| {
        CheckError::Render(format!("{error}; check the SQL your application runs with assert_sql"))
    })?;
    Ok(sql.finish())
}

impl<T> DeclaredTable<Diesel> for T
where
    T: NamedTable + QueryFragment<Pg>,
    <T as diesel::Table>::AllColumns: ColumnTuple,
    <T as diesel::Table>::PrimaryKey: QueryFragment<Pg>,
{
    fn definition(self) -> Result<TableDef, CheckError> {
        let schema = self.schema().map_or_else(SchemaName::public, SchemaName::new);
        let table = TableName::new(schema, RelationName::new(self.table()));
        let columns = <T as diesel::Table>::AllColumns::definitions();
        let key = render(&diesel::Table::primary_key(&self))?;
        let Some(primary_key) = key_columns(&render(&self)?, &key, &columns) else {
            return Err(CheckError::Render(format!(
                "the primary key `{key}` of table `{table}` does not match its columns; \
                 load the tables from a schema file with Schema::toml"
            )));
        };
        Ok(TableDef { table, columns, primary_key, unique: Vec::new() })
    }
}

fn key_columns(table: &str, key: &str, columns: &[ColumnDef]) -> Option<Vec<ColumnName>> {
    let key = format!("{key}, ");
    let mut names = Vec::new();
    let mut rest = key.as_str();
    while !rest.is_empty() {
        let (name, tail) = columns.iter().find_map(|ColumnDef { name, .. }| {
            let quoted = name.as_str().replace('"', "\"\"");
            Some((name, rest.strip_prefix(&format!("{table}.\"{quoted}\", "))?))
        })?;
        names.push(name.clone());
        rest = tail;
    }
    Some(names)
}

#[diagnostic::on_unimplemented(
    message = "sqlws reads `diesel::table!` declarations of at most 32 columns",
    note = "load a wider table from a schema file with `Schema::toml`"
)]
trait ColumnTuple {
    fn definitions() -> Vec<ColumnDef>;
}

macro_rules! column_tuples {
    () => {};
    ($first:ident $($rest:ident)*) => {
        impl<$first: DeclaredColumn, $($rest: DeclaredColumn),*> ColumnTuple
            for ($first, $($rest,)*)
        {
            fn definitions() -> Vec<ColumnDef> {
                vec![$first::definition(), $($rest::definition()),*]
            }
        }

        column_tuples!($($rest)*);
    };
}

column_tuples! {
    C1 C2 C3 C4 C5 C6 C7 C8 C9 C10 C11 C12 C13 C14 C15 C16
    C17 C18 C19 C20 C21 C22 C23 C24 C25 C26 C27 C28 C29 C30 C31 C32
}

trait DeclaredColumn {
    fn definition() -> ColumnDef;
}

impl<C> DeclaredColumn for C
where
    C: Column,
    Pg: HasSqlType<<C as Expression>::SqlType>,
    <C as Expression>::SqlType: sql_types::SqlType<IsNull: Nullability>,
{
    fn definition() -> ColumnDef {
        ColumnDef {
            name: ColumnName::new(C::NAME),
            ty: modeled_type::<<C as Expression>::SqlType>().into(),
            nullable: <<C as Expression>::SqlType as sql_types::SqlType>::IsNull::NULLABLE,
        }
    }
}

trait Nullability {
    const NULLABLE: bool;
}

impl Nullability for is_nullable::NotNull {
    const NULLABLE: bool = false;
}

impl Nullability for is_nullable::IsNullable {
    const NULLABLE: bool = true;
}

fn modeled_type<T>() -> SqlType
where
    Pg: HasSqlType<T>,
{
    let declared = metadata::<T>();
    let modeled = [
        (metadata::<sql_types::SmallInt>(), SqlType::Int),
        (metadata::<sql_types::Integer>(), SqlType::Int),
        (metadata::<sql_types::BigInt>(), SqlType::Int),
        (metadata::<sql_types::Bool>(), SqlType::Bool),
        (metadata::<sql_types::Text>(), SqlType::Text),
        (metadata::<sql_types::Date>(), SqlType::Date),
        (metadata::<sql_types::Timestamp>(), SqlType::Timestamp),
        (metadata::<sql_types::Timestamptz>(), SqlType::TimestampTz),
        (metadata::<sql_types::Numeric>(), SqlType::Numeric),
    ];
    let found = modeled.into_iter().find_map(|(known, ty)| (known == declared).then_some(ty));
    found.unwrap_or(SqlType::Opaque)
}

fn metadata<T>() -> PgTypeMetadata
where
    Pg: HasSqlType<T>,
{
    <Pg as HasSqlType<T>>::metadata(&mut NoDatabase)
}

struct NoDatabase;

impl PgMetadataLookup for NoDatabase {
    fn lookup_type(&mut self, _: &str, _: Option<&str>) -> PgTypeMetadata {
        const INVALID_OID: u32 = 0;
        PgTypeMetadata::new(INVALID_OID, INVALID_OID)
    }
}
