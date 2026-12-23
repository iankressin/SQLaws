use std::collections::BTreeMap;

use sqlws_ir::{
    Catalog, CellValue, ColumnDef, ColumnName, ColumnRef, IrError, ProjectionItem, RelationName,
    RelationalExpression, Row, ScalarExpression, SqlType, TableInstance, TableName, TableSchema,
    ZeroDivisorSite,
};

use crate::call::Call;
use crate::params::{Form, Forms};
use crate::relation::Relation;

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub struct ExampleTable {
    pub name: TableName,
    pub columns: Vec<ColumnDef>,
    pub rows: Vec<Row>,
}

impl ExampleTable {
    #[must_use]
    pub fn public(name: &str, columns: &[(&str, SqlType)], rows: Vec<Vec<CellValue>>) -> Self {
        Self {
            name: TableName::public(name),
            columns: columns.iter().map(|&(column, ty)| nullable_column(column, ty)).collect(),
            rows: rows.into_iter().map(|cells| Row { cells }).collect(),
        }
    }

    fn schema(&self) -> TableSchema {
        TableSchema { columns: self.columns.clone() }
    }

    pub(crate) fn instance(&self) -> TableInstance {
        TableInstance {
            columns: self.columns.iter().map(|column| column.name.clone()).collect(),
            rows: self.rows.clone(),
        }
    }
}

pub(crate) fn nullable_column(name: &str, ty: SqlType) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty: ty.into(), nullable: true }
}

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub struct Example {
    pub name: &'static str,
    pub tables: Vec<ExampleTable>,
    pub subject: TableName,
    pub query: Option<RelationalExpression>,
    pub call: Call,
    pub holds: bool,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct QueryCase {
    pub example: Example,
    pub comparison: Option<TableInstance>,
    pub zero_divisors: Vec<ZeroDivisorSite>,
}

impl Example {
    pub(crate) fn new(
        name: &'static str,
        inputs: Vec<ExampleTable>,
        subject: ExampleTable,
        call: Call,
        holds: bool,
    ) -> Self {
        let subject_name = subject.name.clone();
        let mut tables = inputs;
        tables.push(subject);
        Self { name, tables, subject: subject_name, query: None, call, holds }
    }

    pub(crate) fn with_query(self, query: RelationalExpression) -> Self {
        Self { query: Some(query), ..self }
    }

    #[must_use]
    pub fn first_by(self, table: &str, key: &str, value: &str) -> Self {
        use sqlws_ir::{LimitId, NullPlacement, OrderKey, OrderedLimit, SortDirection};

        let input = RelationalExpression::Scan { table: TableName::public(table), alias: None };
        let order = OrderKey {
            expr: column(key),
            direction: SortDirection::Desc,
            nulls: NullPlacement::Last,
        };
        let limit =
            OrderedLimit { id: LimitId(0), partition: Vec::new(), count: 1, keys: vec![order] };
        let top = RelationalExpression::Limit { input: Box::new(input), limit };
        let item = ProjectionItem { expr: column(value), alias: ColumnName::new(value) };
        self.with_query(RelationalExpression::Project { input: Box::new(top), items: vec![item] })
    }

    #[must_use]
    pub fn catalog(&self) -> Catalog {
        let tables = self.tables.iter().map(|table| (table.name.clone(), table.schema()));
        Catalog { tables: tables.collect() }
    }

    #[must_use]
    pub fn dataset(&self) -> BTreeMap<TableName, TableInstance> {
        self.tables.iter().map(|table| (table.name.clone(), table.instance())).collect()
    }

    /// # Errors
    /// Returns the [`IrError`] that validating the query or reading the subject table gives.
    pub fn site_subject<'c>(&self, catalog: &'c Catalog) -> Result<Relation<'c>, IrError> {
        match &self.query {
            Some(plan) => Relation::from_plan(catalog, plan.clone()),
            None => Relation::from_table(catalog, &self.subject),
        }
    }

    #[must_use]
    pub fn forms(&self, law_forms: Forms) -> Vec<Form> {
        let law_only = self.query.is_some() || self.call.adds_inputs();
        let wanted: &[Form] = if law_only { &[Form::Law] } else { &[Form::Law, Form::Axiom] };
        wanted.iter().copied().filter(|form| law_forms.has(*form)).collect()
    }
}

pub(crate) fn select_where(
    table: &str,
    alias: &str,
    columns: &[&str],
    condition: ScalarExpression,
) -> RelationalExpression {
    let scan = RelationalExpression::Scan {
        table: TableName::public(table),
        alias: Some(RelationName::new(alias)),
    };
    let filter = RelationalExpression::Filter { input: Box::new(scan), predicate: condition };
    let items = columns
        .iter()
        .map(|&name| ProjectionItem { expr: column(name), alias: ColumnName::new(name) })
        .collect();
    RelationalExpression::Project { input: Box::new(filter), items }
}

pub(crate) fn union_all(
    left: RelationalExpression,
    right: RelationalExpression,
) -> RelationalExpression {
    RelationalExpression::UnionAll { left: Box::new(left), right: Box::new(right) }
}

pub(crate) fn column(name: &str) -> ScalarExpression {
    ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new(name)))
}

pub(crate) fn text(value: &str) -> CellValue {
    CellValue::Text(value.to_owned())
}

pub(crate) fn int_cell(value: Option<i128>) -> CellValue {
    value.map_or(CellValue::Null, CellValue::Int)
}

pub(crate) fn int_table<const WIDTH: usize>(
    name: &str,
    columns: [&str; WIDTH],
    rows: &[[Option<i128>; WIDTH]],
) -> ExampleTable {
    let rows = rows.iter().map(|row| row.iter().copied().map(int_cell).collect());
    ExampleTable::public(name, &columns.map(|column| (column, SqlType::Int)), rows.collect())
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{BinaryOp, LawName, Literal};

    use super::*;
    use crate::call::{Input, Value};
    use crate::host::TableRef;
    use crate::testing::{binary, filter, project, scan, table_instance};

    fn null_cell() -> Example {
        let table = int_table("t", ["a"], &[[Some(1)], [None]]);
        let call = Call::new(LawName::new("not_null")).with("column", Value::column("a"));
        Example::new("null_cell", Vec::new(), table, call, false)
    }

    #[test]
    fn example_builds_its_catalog_and_dataset() {
        let example = null_cell();
        let a = ColumnName::new("a");
        let catalog = example.catalog();
        let schema = catalog.table(&TableName::public("t"));
        let expected = ColumnDef { name: a.clone(), ty: SqlType::Int.into(), nullable: true };
        assert_eq!(schema.and_then(|schema| schema.column(&a)), Some(&expected));
        assert_eq!(catalog.tables.len(), 1);
        let dataset = example.dataset();
        assert_eq!(dataset.get(&TableName::public("t")), Some(&table_instance("a", "1, NULL")));
        assert_eq!(dataset.len(), 1);
    }

    #[test]
    fn example_keeps_an_empty_table_and_duplicate_rows() {
        let tables = vec![int_table("empty", ["a"], &[]), int_table("t", ["a"], &[[Some(1)]; 2])];
        let example = Example { tables, ..null_cell() };
        let dataset = example.dataset();
        let rows = |name: &str| dataset.get(&TableName::public(name)).map(|table| table.rows.len());
        assert_eq!(rows("empty"), Some(0));
        assert_eq!(rows("t"), Some(2));
        assert_eq!(example.catalog().tables.len(), 2);
    }

    fn a_is_one() -> ScalarExpression {
        binary(BinaryOp::Eq, column("a"), ScalarExpression::Literal(Literal::Int(1)))
    }

    fn ones_of_t() -> Example {
        let row = |a, b| vec![int_cell(a), text(b)];
        let t_rows = vec![row(Some(1), "x"), row(Some(1), "x"), row(None, "y")];
        let t = ExampleTable::public("t", &[("a", SqlType::Int), ("b", SqlType::Text)], t_rows);
        let out = int_table("out", ["a"], &[[Some(1)]; 2]);
        let query = select_where("t", "t", &["a"], a_is_one());
        Example::new("ones_of_t", vec![t], out, null_cell().call, false).with_query(query)
    }

    #[test]
    fn select_where_builds_a_filtered_scan() {
        let expected = project(filter(scan("t", Some("t")), a_is_one()), &[(column("a"), "a")]);
        let example = ones_of_t();
        assert_eq!(example.query.as_ref(), Some(&expected));
        let tables: Vec<&TableName> = example.tables.iter().map(|table| &table.name).collect();
        assert_eq!(tables, [&TableName::public("t"), &TableName::public("out")]);
        assert_eq!(example.subject, TableName::public("out"));
        let catalog = example.catalog();
        let subject = example.site_subject(&catalog).unwrap();
        assert_eq!(subject.plan(), &expected);
        assert_eq!(subject.table(), None);
        assert_eq!(subject.column_names(), [ColumnName::new("a")]);
    }

    #[test]
    fn site_subject_reads_the_table_or_validates_the_query() {
        let example = null_cell();
        let catalog = example.catalog();
        let subject = example.site_subject(&catalog).unwrap();
        assert_eq!(subject.table(), Some(&TableName::public("t")));
        assert_eq!(subject.plan(), &scan("t", None));
        let example =
            Example { query: Some(select_where("t", "t", &["nope"], a_is_one())), ..ones_of_t() };
        assert!(example.site_subject(&example.catalog()).is_err());
    }

    #[test]
    fn forms_follow_the_query() {
        let query = ones_of_t();
        assert_eq!(query.forms(Forms::Both), [Form::Law]);
        assert_eq!(query.forms(Forms::Law), [Form::Law]);
        assert_eq!(query.forms(Forms::Axiom), []);
        let table = null_cell();
        assert_eq!(table.forms(Forms::Both), [Form::Law, Form::Axiom]);
        assert_eq!(table.forms(Forms::Law), [Form::Law]);
        assert_eq!(table.forms(Forms::Axiom), [Form::Axiom]);
        let input = Input { table: TableRef::of(&TableName::public("u")), column: None };
        for (more_inputs, expected) in
            [(vec![], vec![Form::Law, Form::Axiom]), (vec![input], vec![Form::Law])]
        {
            let call = table.call.clone().with("more_inputs", Value::Inputs(more_inputs));
            assert_eq!(Example { call, ..table.clone() }.forms(Forms::Both), expected);
        }
    }
}
