use napi::bindgen_prelude::{Either3, Either4, Either5};
use napi_derive::napi;
use sqlws_rs::axioms::{self, Interval, Totals};
use sqlws_rs::laws::{self, CountOptions};
use sqlws_rs::sql::column;
use sqlws_rs::{RelationName, SchemaName, SqlNames, SqlRow, Table};

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Relation {
    pub name: String,
    pub schema: Option<String>,
}

impl Table<SqlNames> for Relation {
    fn relation(self) -> (Option<SchemaName>, RelationName) {
        (self.schema.map(SchemaName::new), RelationName::new(self.name))
    }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct AddedInput {
    pub table: Relation,
    pub column: Option<String>,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Count {
    pub input: Relation,
    pub plus: Option<Vec<AddedInput>>,
    pub output: Option<String>,
    pub by: Option<Vec<(String, String)>>,
    pub filtered: Option<bool>,
}

impl Count {
    fn bind(self) -> (Relation, CountOptions<SqlNames, Relation, SqlRow>) {
        let mut options = CountOptions::default();
        if let Some(name) = self.output {
            options = options.output(column(&name));
        }
        for AddedInput { table, column } in self.plus.into_iter().flatten() {
            options = match column {
                Some(column) => options.plus_sum(table, column.as_str()),
                None => options.plus_rows(table),
            };
        }
        for (key, label) in self.by.into_iter().flatten() {
            options = options.by(key.as_str(), column(&label));
        }
        if self.filtered == Some(true) {
            options = options.filtered();
        }
        (self.input, options)
    }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Unique {
    pub columns: Vec<String>,
    pub nulls_distinct: Option<bool>,
}

#[derive(Debug)]
#[napi(string_enum = "snake_case")]
pub enum ColumnKind {
    NotNull,
    Finite,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct ColumnCheck {
    pub kind: ColumnKind,
    pub column: String,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct NoOverlap {
    pub start: String,
    pub end: String,
    pub by: Option<Vec<String>>,
}

#[derive(Debug)]
#[napi(string_enum = "snake_case")]
pub enum CountKind {
    PreservesCount,
    AtMostOnce,
    AtLeastOnce,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct CountLaw {
    pub kind: CountKind,
    pub count: Count,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct SumLaw {
    pub count: Count,
    pub input_column: String,
    pub output_column: String,
}

pub(crate) fn law(
    input: Either5<Unique, ColumnCheck, NoOverlap, CountLaw, SumLaw>,
) -> sqlws_rs::Law {
    match input {
        Either5::A(Unique { columns, nulls_distinct }) => {
            let keys: Vec<_> = columns.iter().map(|key| column(key)).collect();
            if nulls_distinct == Some(true) {
                laws::unique_nulls_distinct(keys)
            } else {
                laws::unique(keys)
            }
        }
        Either5::B(ColumnCheck { kind, column: field }) => match kind {
            ColumnKind::NotNull => laws::not_null(column(&field)),
            ColumnKind::Finite => laws::finite(column(&field)),
        },
        Either5::C(NoOverlap { start, end, by }) => laws::no_overlap(
            column(&start),
            column(&end),
            by.iter().flatten().map(|key| column(key)),
        ),
        Either5::D(CountLaw { kind, count }) => {
            let (table, options) = count.bind();
            match kind {
                CountKind::PreservesCount => laws::preserves_count(table, options),
                CountKind::AtMostOnce => laws::at_most_once(table, options),
                CountKind::AtLeastOnce => laws::at_least_once(table, options),
            }
        }
        Either5::E(SumLaw { count, input_column, output_column }) => {
            let (table, options) = count.bind();
            laws::preserves_sum(table, input_column.as_str(), column(&output_column), options)
        }
    }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct Pairing {
    pub input: Relation,
    pub output: Relation,
    pub by: Option<Vec<(String, String)>>,
}

impl Pairing {
    fn bind(self) -> Totals<SqlNames, Relation, Relation> {
        let mut totals = Totals::new(self.input, self.output);
        for (input, output) in self.by.into_iter().flatten() {
            totals = totals.by(input.as_str(), output.as_str());
        }
        totals
    }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct ForeignKey {
    pub child: Relation,
    pub child_column: String,
    pub parent: Relation,
    pub parent_column: String,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct CountAxiom {
    pub tables: Pairing,
    pub kind: CountKind,
    pub output: Option<String>,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct SumAxiom {
    pub tables: Pairing,
    pub input_column: String,
    pub output_column: String,
}

impl CountAxiom {
    fn bind(self) -> axioms::Axiom {
        let totals = self.tables.bind();
        match (self.kind, self.output.as_deref()) {
            (CountKind::PreservesCount, Some(column)) => totals.preserves_count_in(column),
            (CountKind::PreservesCount, None) => totals.preserves_count(),
            (CountKind::AtMostOnce, Some(column)) => totals.at_most_once_in(column),
            (CountKind::AtMostOnce, None) => totals.at_most_once(),
            (CountKind::AtLeastOnce, Some(column)) => totals.at_least_once_in(column),
            (CountKind::AtLeastOnce, None) => totals.at_least_once(),
        }
    }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct TableAxiom {
    pub table: Relation,
    pub constraint: Either3<Unique, ColumnCheck, NoOverlap>,
}

impl TableAxiom {
    fn bind(self) -> axioms::Axiom {
        let table = self.table;
        match self.constraint {
            Either3::A(Unique { columns, nulls_distinct }) => {
                let keys = columns.iter().map(String::as_str);
                if nulls_distinct == Some(true) {
                    axioms::unique_nulls_distinct(table, keys)
                } else {
                    axioms::unique_by(table, keys)
                }
            }
            Either3::B(ColumnCheck { kind, column }) => match kind {
                ColumnKind::NotNull => axioms::not_null(table, column.as_str()),
                ColumnKind::Finite => axioms::finite(table, column.as_str()),
            },
            Either3::C(NoOverlap { start, end, by }) => {
                let mut interval = Interval::new(start.as_str(), end.as_str());
                for key in by.into_iter().flatten() {
                    interval = interval.by(key.as_str());
                }
                axioms::no_overlap(table, interval)
            }
        }
    }
}

pub(crate) fn axiom(input: Either4<TableAxiom, ForeignKey, CountAxiom, SumAxiom>) -> axioms::Axiom {
    match input {
        Either4::A(rule) => rule.bind(),
        Either4::B(ForeignKey { child, child_column, parent, parent_column }) => {
            axioms::foreign_key(child, child_column.as_str(), parent, parent_column.as_str())
        }
        Either4::C(rule) => rule.bind(),
        Either4::D(SumAxiom { tables, input_column, output_column }) => {
            tables.bind().preserves_sum(input_column.as_str(), output_column.as_str())
        }
    }
}
