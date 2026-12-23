use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, BinaryOp, CaseBranch, Catalog, CellValue, CivilDate,
    CivilTime, ColumnDef, ColumnName, ColumnRef, ColumnType, Date, JoinKind, Literal, Numeric,
    NumericTypmod, ProjectionItem, RelationName, RelationalExpression, ScalarExpression, SqlType,
    TableName, TableSchema, Timestamp, UnaryOp, VerificationBound,
};

pub(crate) fn numeric(text: &str) -> Numeric {
    Numeric::parse_output(text).expect("test numeric must be canonical PostgreSQL output")
}

pub(crate) fn numeric_lit(text: &str) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Numeric(numeric(text)))
}

pub(crate) fn numeric_cell(text: &str) -> CellValue {
    CellValue::Numeric(numeric(text))
}

pub(crate) fn opaque_cell(label: &str) -> CellValue {
    CellValue::Opaque(label.to_owned())
}

pub(crate) fn text_cell(value: &str) -> CellValue {
    CellValue::Text(value.to_owned())
}

pub(crate) fn bound(value: usize) -> VerificationBound {
    VerificationBound::new(value).expect("test bound must be non-zero")
}

pub(crate) fn civil_date(year: i32, month: u8, day: u8) -> Date {
    Date::from_civil(CivilDate::new(year, month, day)).expect("valid civil date")
}

pub(crate) fn civil_timestamp(year: i32, month: u8, day: u8, hour: u8) -> Timestamp {
    let time = CivilTime { hour, ..CivilTime::default() };
    Timestamp::from_civil(CivilDate::new(year, month, day), time).expect("valid civil timestamp")
}

pub(crate) fn uref(column: &str) -> ColumnRef {
    ColumnRef::unqualified(ColumnName::new(column))
}

pub(crate) fn ucol(column: &str) -> ScalarExpression {
    ScalarExpression::Column(uref(column))
}

macro_rules! literals {
    ($($name:ident($ty:ty) => $variant:ident),*) => {$(
        pub(crate) fn $name(value: $ty) -> ScalarExpression {
            ScalarExpression::Literal(Literal::$variant(value))
        }
    )*};
}

literals!(int_lit(i64) => Int, bool_lit(bool) => Bool, date_lit(Date) => Date,
    timestamp_lit(Timestamp) => Timestamp, timestamptz_lit(Timestamp) => TimestampTz,
    typed_null_lit(SqlType) => TypedNull);

pub(crate) fn text_lit(value: &str) -> ScalarExpression {
    ScalarExpression::Literal(Literal::Text(value.to_owned()))
}

pub(crate) fn null_lit() -> ScalarExpression {
    ScalarExpression::Literal(Literal::Null)
}

pub(crate) fn unary(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Unary { op, expr: Box::new(expr) }
}

pub(crate) fn is_null(expr: ScalarExpression) -> ScalarExpression {
    unary(UnaryOp::IsNull, expr)
}

pub(crate) fn is_not_null(expr: ScalarExpression) -> ScalarExpression {
    unary(UnaryOp::IsNotNull, expr)
}

pub(crate) fn bin(
    op: BinaryOp,
    left: ScalarExpression,
    right: ScalarExpression,
) -> ScalarExpression {
    ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
}

macro_rules! binary_operators {
    ($($name:ident => $op:ident),*) => {$(
        pub(crate) fn $name(left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
            bin(BinaryOp::$op, left, right)
        }
    )*};
}

binary_operators!(and => And, or => Or, eq => Eq, neq => Neq, gt => Gt, gte => Gte, lt => Lt,
    lte => Lte, add => Add, sub => Sub, mul => Mul);

pub(crate) fn case_when<const N: usize>(
    branches: [(ScalarExpression, ScalarExpression); N],
    otherwise: ScalarExpression,
) -> ScalarExpression {
    let branches = branches.map(|(condition, value)| CaseBranch { condition, value }).into();
    ScalarExpression::Case { branches, otherwise: Box::new(otherwise) }
}

pub(crate) fn filter(
    input: RelationalExpression,
    predicate: ScalarExpression,
) -> RelationalExpression {
    RelationalExpression::Filter { input: Box::new(input), predicate }
}

pub(crate) fn project(
    input: RelationalExpression,
    items: Vec<(ScalarExpression, &str)>,
) -> RelationalExpression {
    RelationalExpression::Project {
        input: Box::new(input),
        items: items.into_iter().map(|(expr, alias)| proj_item(expr, alias)).collect(),
    }
}

pub(crate) fn proj_item(expr: ScalarExpression, alias: &str) -> ProjectionItem {
    ProjectionItem { expr, alias: ColumnName::new(alias) }
}

pub(crate) fn join(
    kind: JoinKind,
    left: RelationalExpression,
    right: RelationalExpression,
    on: ScalarExpression,
) -> RelationalExpression {
    RelationalExpression::Join { kind, left: Box::new(left), right: Box::new(right), on }
}

pub(crate) fn union_all(
    left: RelationalExpression,
    right: RelationalExpression,
) -> RelationalExpression {
    RelationalExpression::UnionAll { left: Box::new(left), right: Box::new(right) }
}

pub(crate) fn aggregate(
    input: RelationalExpression,
    group_by: Vec<ColumnRef>,
    aggregates: Vec<AggregateExpression>,
) -> RelationalExpression {
    RelationalExpression::Aggregate { input: Box::new(input), group_by, aggregates }
}

pub(crate) fn distinct(input: RelationalExpression) -> RelationalExpression {
    RelationalExpression::Distinct { input: Box::new(input) }
}

pub(crate) fn rename(input: RelationalExpression, alias: &str) -> RelationalExpression {
    RelationalExpression::Rename { input: Box::new(input), alias: RelationName::new(alias) }
}

pub(crate) fn scan_table(table: &TableName) -> RelationalExpression {
    RelationalExpression::Scan { table: table.clone(), alias: None }
}

pub(crate) fn agg_item(op: AggOp, alias: &str) -> AggregateExpression {
    AggregateExpression { op, alias: ColumnName::new(alias) }
}

pub(crate) fn agg_sum(column: ColumnRef, alias: &str) -> AggregateExpression {
    agg_item(AggOp::of(AggFunc::Sum, column), alias)
}

pub(crate) fn agg_count(column: ColumnRef, alias: &str) -> AggregateExpression {
    agg_item(AggOp::of(AggFunc::Count, column), alias)
}

pub(crate) fn agg_count_star(alias: &str) -> AggregateExpression {
    agg_item(AggOp::count_star(), alias)
}

pub(crate) fn columns(ddl: &str) -> Vec<ColumnDef> {
    let definition = |text: &str| {
        let words: Vec<&str> = text.split_whitespace().collect();
        let (name, ty, nullable) = match words.as_slice() {
            [name, ty] => (*name, *ty, true),
            [name, ty, "not", "null"] => (*name, *ty, false),
            _ => panic!("expected `name type [not null]`, got `{text}`"),
        };
        ColumnDef { name: ColumnName::new(name), ty: column_type(ty), nullable }
    };
    ddl.split(", ").map(definition).collect()
}

fn column_type(name: &str) -> ColumnType {
    let Some(typmod) = name.strip_prefix("numeric(").and_then(|rest| rest.strip_suffix(')')) else {
        return sql_type(name).into();
    };
    let (precision, scale) = typmod.split_once(',').expect("numeric(precision,scale)");
    let precision = precision.parse().expect("a numeric precision");
    let scale = scale.parse().expect("a numeric scale");
    ColumnType::numeric(Some(NumericTypmod::new(precision, scale).expect("a valid typmod")))
}

fn sql_type(name: &str) -> SqlType {
    match name {
        "int" => SqlType::Int,
        "bool" => SqlType::Bool,
        "text" => SqlType::Text,
        "date" => SqlType::Date,
        "timestamp" => SqlType::Timestamp,
        "timestamptz" => SqlType::TimestampTz,
        "numeric" => SqlType::Numeric,
        "opaque" => SqlType::Opaque,
        _ => panic!("unknown column type `{name}`"),
    }
}

pub(crate) fn table_name(name: &str) -> TableName {
    name.split_once('.').map_or_else(
        || TableName::public(name),
        |(schema, table)| TableName::qualified(schema, table),
    )
}

pub(crate) fn tables(specs: &[(&str, &str)]) -> Catalog {
    let table = |&(name, ddl)| (table_name(name), TableSchema { columns: columns(ddl) });
    Catalog { tables: specs.iter().map(table).collect() }
}
