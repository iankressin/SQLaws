use std::collections::BTreeMap;

use sqlws_ir::{
    Catalog, CellValue, ColumnDef, ColumnName, ColumnRef, IrError, ProjectionItem, RelationName,
    RelationalExpression, Row, ScalarExpression, SqlType, TableInstance, TableName, TableSchema,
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

    fn instance(&self) -> TableInstance {
        TableInstance {
            columns: self.columns.iter().map(|column| column.name.clone()).collect(),
            rows: self.rows.clone(),
        }
    }
}

fn nullable_column(name: &str, ty: SqlType) -> ColumnDef {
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

impl Example {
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
        let wanted: &[Form] =
            if self.query.is_some() { &[Form::Law] } else { &[Form::Law, Form::Axiom] };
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

pub(crate) fn column(name: &str) -> ScalarExpression {
    ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new(name)))
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{
        BinaryOp, CellValue, ColumnDef, ColumnName, ColumnRef, LawName, Literal, ProjectionItem,
        RelationName, RelationalExpression, Row, ScalarExpression, SqlType, TableInstance,
        TableName,
    };

    use super::{Example, ExampleTable, column, select_where};
    use crate::call::{Call, Value};
    use crate::params::{Form, Forms};

    fn null_cell() -> Example {
        Example {
            name: "null_cell",
            tables: vec![ExampleTable::public(
                "t",
                &[("a", SqlType::Int)],
                vec![vec![CellValue::Int(1)], vec![CellValue::Null]],
            )],
            subject: TableName::public("t"),
            query: None,
            call: Call::new(LawName::new("not_null")).with("column", Value::column("a")),
            holds: false,
        }
    }

    #[test]
    fn example_builds_its_catalog_and_dataset() {
        let example = null_cell();
        let a = ColumnName::new("a");

        let catalog = example.catalog();
        let schema = catalog.table(&TableName::public("t"));
        assert_eq!(
            schema.and_then(|schema| schema.column(&a)),
            Some(&ColumnDef { name: a.clone(), ty: SqlType::Int.into(), nullable: true })
        );
        assert_eq!(catalog.tables.len(), 1);

        let dataset = example.dataset();
        let expected = TableInstance {
            columns: vec![a],
            rows: vec![
                Row { cells: vec![CellValue::Int(1)] },
                Row { cells: vec![CellValue::Null] },
            ],
        };
        assert_eq!(dataset.get(&TableName::public("t")), Some(&expected));
        assert_eq!(dataset.len(), 1);
    }

    #[test]
    fn example_keeps_an_empty_table_and_duplicate_rows() {
        let duplicate = vec![CellValue::Int(1)];
        let example = Example {
            tables: vec![
                ExampleTable::public("empty", &[("a", SqlType::Int)], Vec::new()),
                ExampleTable::public(
                    "t",
                    &[("a", SqlType::Int)],
                    vec![duplicate.clone(), duplicate],
                ),
            ],
            ..null_cell()
        };

        let dataset = example.dataset();
        let rows = |name: &str| dataset.get(&TableName::public(name)).map(|table| table.rows.len());
        assert_eq!(rows("empty"), Some(0));
        assert_eq!(rows("t"), Some(2));
        assert_eq!(example.catalog().tables.len(), 2);
    }

    fn a_is_one() -> ScalarExpression {
        ScalarExpression::Binary {
            op: BinaryOp::Eq,
            left: Box::new(column("a")),
            right: Box::new(ScalarExpression::Literal(Literal::Int(1))),
        }
    }

    fn ones_of_t() -> Example {
        let t = ExampleTable::public(
            "t",
            &[("a", SqlType::Int), ("b", SqlType::Text)],
            vec![
                vec![CellValue::Int(1), CellValue::Text(String::from("x"))],
                vec![CellValue::Int(1), CellValue::Text(String::from("x"))],
                vec![CellValue::Null, CellValue::Text(String::from("y"))],
            ],
        );
        let out = ExampleTable::public(
            "out",
            &[("a", SqlType::Int)],
            vec![vec![CellValue::Int(1)], vec![CellValue::Int(1)]],
        );
        Example {
            name: "ones_of_t",
            subject: out.name.clone(),
            tables: vec![t, out],
            query: Some(select_where("t", "t", &["a"], a_is_one())),
            ..null_cell()
        }
    }

    #[test]
    fn select_where_builds_a_filtered_scan() {
        let a = ColumnName::new("a");
        let scan = RelationalExpression::Scan {
            table: TableName::public("t"),
            alias: Some(RelationName::new("t")),
        };
        let unqualified_a = ScalarExpression::Column(ColumnRef { table: None, column: a.clone() });
        let expected = RelationalExpression::Project {
            input: Box::new(RelationalExpression::Filter {
                input: Box::new(scan),
                predicate: a_is_one(),
            }),
            items: vec![ProjectionItem { expr: unqualified_a, alias: a.clone() }],
        };
        let example = ones_of_t();
        assert_eq!(example.query.as_ref(), Some(&expected));

        let catalog = example.catalog();
        let subject = example.site_subject(&catalog).unwrap();
        assert_eq!(subject.plan(), &expected);
        assert_eq!(subject.table(), None);
        let names: Vec<&ColumnName> =
            subject.columns().columns.iter().map(|column| &column.name).collect();
        assert_eq!(names, [&a]);
    }

    #[test]
    fn site_subject_of_a_table_example_is_the_table() {
        let example = null_cell();
        let catalog = example.catalog();
        let subject = example.site_subject(&catalog).unwrap();
        assert_eq!(subject.table(), Some(&TableName::public("t")));
        assert_eq!(
            subject.plan(),
            &RelationalExpression::Scan { table: TableName::public("t"), alias: None }
        );
    }

    #[test]
    fn site_subject_rejects_a_query_over_a_missing_column() {
        let example =
            Example { query: Some(select_where("t", "t", &["nope"], a_is_one())), ..ones_of_t() };
        let catalog = example.catalog();
        assert!(example.site_subject(&catalog).is_err());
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
    }
}
