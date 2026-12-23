use sqlws_ir::LawName;
use sqlws_laws::{Call, Param, Params, SubjectFields, Value};

pub(crate) const KEYED: Params =
    Params { positional: &[], options: &[Param::KeyMap("by")], subject: SubjectFields::TABLE };

pub(crate) const INTERVAL: Params = Params {
    positional: &[Param::Column("start"), Param::Column("end")],
    options: &[Param::Columns("by")],
    subject: SubjectFields::TABLE,
};

pub(crate) const COUNTED: Params = Params {
    positional: &[Param::OptionalArrow(
        &Param::Table { table: "input_table", schema: "input_schema" },
        &Param::Column("output_column"),
    )],
    options: &[Param::Flag("filtered")],
    subject: SubjectFields::OUTPUT,
};

pub(crate) const CONDITION: Params = Params {
    positional: &[Param::Predicate("condition")],
    options: &[],
    subject: SubjectFields::TABLE,
};

pub(crate) fn law() -> LawName {
    LawName::new("law")
}

pub(crate) fn call(fields: &[&(&str, Value)]) -> Call {
    fields.iter().fold(Call::new(law()), |call, (field, value)| call.with(field, value.clone()))
}
