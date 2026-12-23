use sqlws_ir::{ColumnName, LawName, RelationName, SchemaName};
use sqlws_laws::{Call, Input, Param, Params, SubjectFields, TableRef, Value};

pub(crate) const KEYED: Params =
    Params { positional: &[], options: &[Param::KeyMap("by")], subject: SubjectFields::TABLE };

pub(crate) const INTERVAL: Params = Params {
    positional: &[Param::Column("start"), Param::Column("end")],
    options: &[Param::Columns("by")],
    subject: SubjectFields::TABLE,
};

pub(crate) const COUNTED: Params = Params {
    positional: &[Param::OptionalArrow(
        &Param::Inputs {
            first: &Param::Table { table: "input_table", schema: "input_schema" },
            rest: "more_inputs",
        },
        &Param::Column("output_column"),
    )],
    options: &[Param::Flag("filtered")],
    subject: SubjectFields::OUTPUT,
};

pub(crate) const SUMMED: Params = Params {
    positional: &[Param::Arrow(
        &Param::Inputs {
            first: &Param::TableColumn {
                table: "input_table",
                schema: "input_schema",
                column: "input_column",
            },
            rest: "more_inputs",
        },
        &Param::Column("output_column"),
    )],
    options: &[],
    subject: SubjectFields::OUTPUT,
};

pub(crate) fn law() -> LawName {
    LawName::new("law")
}

pub(crate) fn input(schema: Option<&str>, table: &str, column: Option<&str>) -> Input {
    let table = TableRef { schema: schema.map(SchemaName::new), name: RelationName::new(table) };
    Input { table, column: column.map(ColumnName::new) }
}

pub(crate) fn call(fields: &[&(&str, Value)]) -> Call {
    fields.iter().fold(Call::new(law()), |call, (field, value)| call.with(field, value.clone()))
}
