use ::sea_orm::sea_query::{ColumnType as DeclaredType, SelectStatement};
use ::sea_orm::{
    ColumnTrait, DbBackend, EntityTrait, FromQueryResult, Iden, Iterable, PrimaryKeyToColumn,
    QueryTrait, SelectModel, Selector,
};
use sqlws_ir::{ColumnDef, ColumnType, NumericTypmod, TableName};

use super::{DeclaredTable, TableDef};
use crate::{
    CheckError, ColumnName, InputColumn, Query, RelationName, SchemaName, SqlType, Statement,
    Table, UnmappedQuery,
};

#[derive(Debug, Clone, Copy)]
pub struct SeaOrm;

impl<E: EntityTrait> Table<SeaOrm> for E {
    fn relation(self) -> (Option<SchemaName>, RelationName) {
        (self.schema_name().map(SchemaName::new), RelationName::new(Iden::to_string(&self)))
    }
}

impl<C> InputColumn<SeaOrm, C::EntityName> for C
where
    C: ColumnTrait<EntityName: EntityTrait<Column = C>>,
{
    fn name(self) -> ColumnName {
        column_name(self)
    }
}

impl<M: FromQueryResult> Query for Selector<SelectModel<M>> {
    type Adapter = SeaOrm;
    type Row = M;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(self.into_statement(DbBackend::Postgres).sql))
    }
}

impl<Q: QueryTrait<QueryStatement = SelectStatement>> UnmappedQuery<SeaOrm> for Q {
    const POSITIONAL: bool = false;

    fn render_unmapped(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(self.build(DbBackend::Postgres).sql))
    }
}

impl<E: EntityTrait> DeclaredTable<SeaOrm> for E {
    fn definition(self) -> Result<TableDef, CheckError> {
        let (schema, name) = Table::<SeaOrm>::relation(self);
        let table = TableName::new(schema.unwrap_or_else(SchemaName::public), name);
        let mut columns = Vec::new();
        let mut unique = Vec::new();
        for column in E::Column::iter() {
            let (name, declared) = (column_name(column), column.def());
            let Some(ty) = modeled_type(declared.get_column_type()) else {
                return Err(CheckError::Render(format!(
                    "column `{name}` of table `{table}` has a type that sqlws cannot model; \
                 load the tables from a schema file with Schema::toml"
                )));
            };
            if declared.is_unique() {
                unique.push(name.clone());
            }
            columns.push(ColumnDef { name, ty, nullable: declared.is_null() });
        }
        let primary_key = E::PrimaryKey::iter().map(|key| column_name(key.into_column())).collect();
        Ok(TableDef { table, columns, primary_key, unique })
    }
}

fn column_name(column: impl ColumnTrait) -> ColumnName {
    ColumnName::new(Iden::to_string(&column))
}

fn modeled_type(declared: &DeclaredType) -> Option<ColumnType> {
    let modeled = match declared {
        DeclaredType::TinyInteger
        | DeclaredType::SmallInteger
        | DeclaredType::Integer
        | DeclaredType::BigInteger
        | DeclaredType::TinyUnsigned
        | DeclaredType::SmallUnsigned
        | DeclaredType::Unsigned
        | DeclaredType::BigUnsigned => SqlType::Int,
        DeclaredType::Boolean => SqlType::Bool,
        DeclaredType::String(_) | DeclaredType::Text => SqlType::Text,
        DeclaredType::Date => SqlType::Date,
        DeclaredType::DateTime | DeclaredType::Timestamp => SqlType::Timestamp,
        DeclaredType::TimestampWithTimeZone => SqlType::TimestampTz,
        DeclaredType::Decimal(None) => SqlType::Numeric,
        DeclaredType::Decimal(Some((precision, scale))) => {
            let typmod = NumericTypmod::from_raw((*precision).into(), (*scale).into()).ok()?;
            return Some(ColumnType::numeric(Some(typmod)));
        }
        DeclaredType::Array(element) => modeled_type(element).map(|_| SqlType::Opaque)?,
        DeclaredType::Char(_)
        | DeclaredType::Blob
        | DeclaredType::Float
        | DeclaredType::Double
        | DeclaredType::Time
        | DeclaredType::Interval(..)
        | DeclaredType::Binary(_)
        | DeclaredType::VarBinary(_)
        | DeclaredType::Bit(_)
        | DeclaredType::VarBit(_)
        | DeclaredType::Money(_)
        | DeclaredType::Json
        | DeclaredType::JsonBinary
        | DeclaredType::Uuid
        | DeclaredType::Enum { .. }
        | DeclaredType::Vector(_)
        | DeclaredType::Cidr
        | DeclaredType::Inet
        | DeclaredType::MacAddr
        | DeclaredType::LTree => SqlType::Opaque,
        DeclaredType::Year | DeclaredType::Custom(_) | _ => return None,
    };
    Some(modeled.into())
}

#[cfg(test)]
mod tests {
    use ::sea_orm::sea_query::{ColumnType as DeclaredType, RcOrArc, StringLen};
    use sqlws_ir::{ColumnType, NumericTypmod, SqlType};

    use super::modeled_type;

    #[test]
    fn declared_types_are_modeled_kept_opaque_or_refused() {
        let array = |element| DeclaredType::Array(RcOrArc::new(element));
        let cents = ColumnType::numeric(Some(NumericTypmod::new(10, 2).unwrap()));
        let cases = [
            (DeclaredType::SmallInteger, Some(SqlType::Int.into())),
            (DeclaredType::BigUnsigned, Some(SqlType::Int.into())),
            (DeclaredType::Boolean, Some(SqlType::Bool.into())),
            (DeclaredType::String(StringLen::N(8)), Some(SqlType::Text.into())),
            (DeclaredType::Text, Some(SqlType::Text.into())),
            (DeclaredType::Date, Some(SqlType::Date.into())),
            (DeclaredType::DateTime, Some(SqlType::Timestamp.into())),
            (DeclaredType::TimestampWithTimeZone, Some(SqlType::TimestampTz.into())),
            (DeclaredType::Decimal(None), Some(SqlType::Numeric.into())),
            (DeclaredType::Decimal(Some((10, 2))), Some(cents)),
            (DeclaredType::Char(Some(8)), Some(SqlType::Opaque.into())),
            (DeclaredType::Double, Some(SqlType::Opaque.into())),
            (DeclaredType::Uuid, Some(SqlType::Opaque.into())),
            (array(DeclaredType::Integer), Some(SqlType::Opaque.into())),
            (DeclaredType::Decimal(Some((0, 2))), None),
            (DeclaredType::Year, None),
            (DeclaredType::custom("circle"), None),
            (array(DeclaredType::custom("circle")), None),
        ];
        for (declared, expected) in cases {
            assert_eq!(modeled_type(&declared), expected, "{declared:?}");
        }
    }
}
