use sqlws_ir::{
    BinaryOp, Catalog, CellValue, ColumnName, ColumnRef, LawName, Literal, Message, Numeric, Piece,
    Probe, ProjectionItem, RelationName, RelationalExpression, Row, ScalarExpression, SchemaName,
    SqlType, TableInstance, TableName, TableSchema, UnaryOp, validate_plan,
};

pub(crate) use crate::example::column;
use crate::example::nullable_column;
use crate::host::{Host, HostError, TableRef};
use crate::params::{Form, Params};
use crate::relation::Relation;
use crate::site::Site;
use crate::sql_text::SqlText;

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

    fn predicate(
        &self,
        condition: &SqlText,
        over: &Relation<'_>,
    ) -> Result<ScalarExpression, HostError> {
        let parsed = condition.as_str().rsplit_once(" > ");
        let parsed = parsed.and_then(|(column, value)| Some((column, value.parse().ok()?)));
        let (column, value) = parsed.ok_or_else(|| HostError::Condition {
            condition: condition.clone(),
            reason: "expected `column > integer`".to_owned(),
        })?;
        let column = over.col(&ColumnName::new(column.trim_matches('"')))?;
        Ok(binary(BinaryOp::Gt, column, ScalarExpression::Literal(Literal::Int(value))))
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

pub(crate) fn fixture(tables: &[&str], subject: &str) -> Fixture {
    let catalog = schema_catalog(tables);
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

pub(crate) fn schema_catalog(tables: &[&str]) -> Catalog {
    let tables = tables.iter().map(|table| {
        let (name, columns) = table.split_once(':').unwrap();
        let columns = columns.split(',').map(|column| {
            let (column, ty) = column.trim().split_once(' ').unwrap();
            nullable_column(column, sql_type(ty))
        });
        (TableName::public(name), TableSchema { columns: columns.collect() })
    });
    Catalog { tables: tables.collect() }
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

pub(crate) fn table_instance(columns: &str, rows: &str) -> TableInstance {
    let columns = columns.split_whitespace().map(ColumnName::new).collect();
    let row_texts = rows.split(',').filter(|row| !row.trim().is_empty());
    let parsed = row_texts.map(|row| Row { cells: row.split_whitespace().map(cell).collect() });
    TableInstance { columns, rows: parsed.collect() }
}

fn cell(token: &str) -> CellValue {
    if token == "NULL" {
        return CellValue::Null;
    }
    if let Ok(value) = token.parse() {
        return CellValue::Int(value);
    }
    if token.contains('.') || token == "NaN" {
        return CellValue::Numeric(Numeric::parse_output(token).unwrap());
    }
    CellValue::Text(token.to_owned())
}

pub(crate) fn law(name: &str) -> LawName {
    LawName::new(name)
}

pub(crate) fn law_params(name: &str) -> Params {
    crate::laws::params(&law(name)).unwrap()
}

pub(crate) fn name(text: &str) -> ColumnName {
    ColumnName::new(text)
}

pub(crate) fn names(list: &[&str]) -> Vec<ColumnName> {
    list.iter().copied().map(ColumnName::new).collect()
}

pub(crate) fn plan_columns(catalog: &Catalog, plan: &RelationalExpression) -> Vec<String> {
    let output = validate_plan(catalog, plan).unwrap();
    output.columns.iter().map(|column| column.name.to_string()).collect()
}

pub(crate) fn assert_probe_columns(catalog: &Catalog, probes: &[Probe], expected: &[&str]) {
    for probe in probes {
        assert_eq!(plan_columns(catalog, &probe.rows), expected);
    }
}

pub(crate) fn table_relation<'c>(catalog: &'c Catalog, table: &str) -> Relation<'c> {
    Relation::from_table(catalog, &TableName::public(table)).unwrap()
}

pub(crate) fn scan(table: &str, alias: Option<&str>) -> RelationalExpression {
    let alias = alias.map(RelationName::new);
    RelationalExpression::Scan { table: TableName::public(table), alias }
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
        .map(|(expr, alias)| ProjectionItem { expr: expr.clone(), alias: ColumnName::new(*alias) })
        .collect();
    RelationalExpression::Project { input: Box::new(input), items }
}

pub(crate) fn projected_filter(
    plan: &RelationalExpression,
) -> (&RelationalExpression, &ScalarExpression, &[ProjectionItem]) {
    let RelationalExpression::Project { input, items } = plan else {
        panic!("plan is not a projection: {plan:?}");
    };
    let RelationalExpression::Filter { input, predicate } = input.as_ref() else {
        panic!("plan projects no filter: {plan:?}");
    };
    (input, predicate, items)
}

pub(crate) fn qualified(scope: &str, name: &str) -> ScalarExpression {
    ScalarExpression::Column(ColumnRef::qualified(RelationName::new(scope), ColumnName::new(name)))
}

pub(crate) fn unary(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
    ScalarExpression::unary(op, expr)
}

pub(crate) fn binary(
    op: BinaryOp,
    left: ScalarExpression,
    right: ScalarExpression,
) -> ScalarExpression {
    ScalarExpression::binary(op, left, right)
}

pub(crate) fn coalesce(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    binary(BinaryOp::Coalesce, left, right)
}

pub(crate) fn plus(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    binary(BinaryOp::Add, left, right)
}
