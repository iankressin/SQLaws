use sqlws_ir::{
    Catalog, ColumnDef, ColumnName, Message, Piece, SchemaName, SqlType, TableName, TableSchema,
};

use crate::host::{Host, HostError, TableRef};
use crate::params::Form;
use crate::relation::Relation;
use crate::site::Site;

#[derive(Debug, Clone, Copy)]
pub(crate) struct PublicHost<'c> {
    pub(crate) catalog: &'c Catalog,
}

impl Host for PublicHost<'_> {
    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
        let schema = name.schema.clone().unwrap_or_else(SchemaName::public);
        let table = TableName::new(schema, name.name.clone());
        if self.catalog.table(&table).is_none() {
            return Err(HostError::UnknownTable(name.clone()));
        }
        Ok(Relation::from_table(self.catalog, &table)?)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum LawSubject {
    Table,
    Query,
}

#[derive(Debug, Clone)]
pub(crate) struct Fixture {
    pub(crate) catalog: Catalog,
    pub(crate) subject: TableName,
    pub(crate) law_subject: LawSubject,
}

/// Builds a fixture whose tables are written as in [`fixtures::schema_catalog`].
pub(crate) fn fixture(tables: &[&str], subject: &str) -> Fixture {
    let catalog = fixtures::schema_catalog(tables);
    Fixture { catalog, subject: TableName::public(subject), law_subject: LawSubject::Table }
}

impl Fixture {
    pub(crate) fn site<T>(&self, form: Form, run: impl FnOnce(&Site<'_>) -> T) -> T {
        let host = PublicHost { catalog: &self.catalog };
        let table = Relation::from_table(&self.catalog, &self.subject).unwrap();
        let subject = match (form, self.law_subject) {
            (Form::Law, LawSubject::Query) => {
                Relation::from_plan(&self.catalog, table.into_plan()).unwrap()
            }
            (Form::Law, LawSubject::Table)
            | (Form::Axiom, LawSubject::Table | LawSubject::Query) => table,
        };
        run(&Site { subject: &subject, host: &host, form })
    }

    pub(crate) fn renamed(mut self, from: &str, to: &TableName) -> Self {
        let from = TableName::public(from);
        let schema = self.catalog.tables.remove(&from).unwrap();
        self.catalog.tables.insert(to.clone(), schema);
        if self.subject == from {
            self.subject = to.clone();
        }
        self
    }
}

/// Builds a probe message from a template where `{name}` is a value and `{#name}` a count.
pub(crate) fn says(template: &str) -> Message {
    let mut pieces = Vec::new();
    let mut rest = template;
    while let Some((text, after)) = rest.split_once('{') {
        let (slot, after) = after.split_once('}').unwrap();
        if !text.is_empty() {
            pieces.push(Piece::Text(text.to_owned()));
        }
        let piece = match slot.strip_prefix('#') {
            Some(count) => Piece::Count(ColumnName::new(count)),
            None => Piece::Value(ColumnName::new(slot)),
        };
        pieces.push(piece);
        rest = after;
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest.to_owned()));
    }
    Message(pieces)
}

pub(crate) fn public_catalog(tables: &[(&str, &[(&str, SqlType)])]) -> Catalog {
    let tables = tables
        .iter()
        .map(|(name, columns)| (TableName::public(*name), nullable_columns(columns)))
        .collect();
    Catalog { tables }
}

fn nullable_columns(columns: &[(&str, SqlType)]) -> TableSchema {
    let columns = columns
        .iter()
        .map(|(name, ty)| ColumnDef {
            name: ColumnName::new(*name),
            ty: (*ty).into(),
            nullable: true,
        })
        .collect();
    TableSchema { columns }
}

pub(crate) mod fixtures {
    use sqlws_ir::{
        Catalog, CellValue, ColumnName, Decimal, Numeric, Row, SqlType, TableInstance, TableName,
    };

    use super::public_catalog;
    use crate::relation::Relation;

    /// Builds a catalog of nullable `public` tables, each written `"table: column type, ..."`.
    pub(crate) fn schema_catalog(tables: &[&str]) -> Catalog {
        let parsed: Vec<(&str, Vec<(&str, SqlType)>)> =
            tables.iter().map(|table| parse_table(table)).collect();
        let borrowed: Vec<(&str, &[(&str, SqlType)])> =
            parsed.iter().map(|(name, columns)| (*name, columns.as_slice())).collect();
        public_catalog(&borrowed)
    }

    fn parse_table(table: &str) -> (&str, Vec<(&str, SqlType)>) {
        let (name, columns) = table.split_once(':').unwrap();
        let columns = columns
            .split(',')
            .map(|column| {
                let (column, ty) = column.trim().split_once(' ').unwrap();
                (column, sql_type(ty))
            })
            .collect();
        (name, columns)
    }

    fn sql_type(name: &str) -> SqlType {
        match name {
            "int" => SqlType::Int,
            "numeric" => SqlType::Numeric,
            "bool" => SqlType::Bool,
            "text" => SqlType::Text,
            "date" => SqlType::Date,
            "timestamp" => SqlType::Timestamp,
            "timestamptz" => SqlType::TimestampTz,
            "opaque" => SqlType::Opaque,
            other => panic!("unknown column type `{other}`"),
        }
    }

    /// Builds rows from `"cell cell, cell cell"`, where a cell is `NULL`, an integer, a decimal
    /// with a `.`, or else text; an empty string is no rows.
    pub(crate) fn table_instance(columns: &str, rows: &str) -> TableInstance {
        let columns = columns.split_whitespace().map(ColumnName::new).collect();
        let rows = rows
            .split(',')
            .filter(|row| !row.trim().is_empty())
            .map(|row| Row { cells: row.split_whitespace().map(cell).collect() })
            .collect();
        TableInstance { columns, rows }
    }

    fn cell(token: &str) -> CellValue {
        if token == "NULL" {
            return CellValue::Null;
        }
        if let Ok(value) = token.parse() {
            return CellValue::Int(value);
        }
        if token.contains('.') {
            return CellValue::Numeric(Numeric::Finite(Decimal::from_plain_str(token).unwrap()));
        }
        CellValue::Text(token.to_owned())
    }

    pub(crate) fn table_relation<'c>(catalog: &'c Catalog, table: &str) -> Relation<'c> {
        Relation::from_table(catalog, &TableName::public(table)).unwrap()
    }
}

pub(crate) mod plans {
    use sqlws_ir::{
        BinaryOp, ColumnName, ColumnRef, ProjectionItem, RelationName, RelationalExpression,
        ScalarExpression, TableName, UnaryOp,
    };

    pub(crate) fn scan(table: &str, alias: Option<&str>) -> RelationalExpression {
        RelationalExpression::Scan {
            table: TableName::public(table),
            alias: alias.map(RelationName::new),
        }
    }

    pub(crate) fn filter(
        input: RelationalExpression,
        predicate: ScalarExpression,
    ) -> RelationalExpression {
        RelationalExpression::Filter { input: Box::new(input), predicate }
    }

    pub(crate) fn project(
        input: RelationalExpression,
        items: &[(ScalarExpression, &str)],
    ) -> RelationalExpression {
        let items = items
            .iter()
            .map(|(expr, alias)| ProjectionItem {
                expr: expr.clone(),
                alias: ColumnName::new(*alias),
            })
            .collect();
        RelationalExpression::Project { input: Box::new(input), items }
    }

    pub(crate) fn column(name: &str) -> ScalarExpression {
        ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new(name)))
    }

    pub(crate) fn qualified(scope: &str, name: &str) -> ScalarExpression {
        ScalarExpression::Column(ColumnRef::qualified(
            RelationName::new(scope),
            ColumnName::new(name),
        ))
    }

    pub(crate) fn unary(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
        ScalarExpression::Unary { op, expr: Box::new(expr) }
    }

    pub(crate) fn binary(
        op: BinaryOp,
        left: ScalarExpression,
        right: ScalarExpression,
    ) -> ScalarExpression {
        ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
    }
}
