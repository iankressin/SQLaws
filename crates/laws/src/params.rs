use std::fmt;

use crate::output::OutputContract;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub enum Form {
    Law,
    Axiom,
}

impl fmt::Display for Form {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Law => "law",
            Self::Axiom => "axiom",
        };
        f.write_str(name)
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub enum Forms {
    Law,
    Axiom,
    Both,
}

impl Forms {
    #[must_use]
    pub const fn has(self, form: Form) -> bool {
        match (self, form) {
            (Self::Both, Form::Law | Form::Axiom)
            | (Self::Law, Form::Law)
            | (Self::Axiom, Form::Axiom) => true,
            (Self::Law, Form::Axiom) | (Self::Axiom, Form::Law) => false,
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub enum Param {
    Table {
        table: &'static str,
        schema: &'static str,
    },
    TableColumn {
        table: &'static str,
        schema: &'static str,
        column: &'static str,
    },
    Column(&'static str),
    Columns(&'static str),
    Output(&'static str),
    Reference(&'static str),
    Keyword {
        field: &'static str,
        choices: &'static [&'static str],
    },
    Flag(&'static str),
    KeyMap(&'static str),
    /// Inputs joined by `+`. `first` declares the first input, and the field `rest` holds the others.
    Inputs {
        first: &'static Param,
        rest: &'static str,
    },
    Arrow(&'static Param, &'static Param),
    OptionalArrow(&'static Param, &'static Param),
}

impl Param {
    fn syntax(&self) -> String {
        match self {
            Self::Table { table, schema } => format!("[{schema}.]{table}"),
            Self::TableColumn { table, schema, column } => format!("[{schema}.]{table}.{column}"),
            Self::Column(name) | Self::Columns(name) => (*name).to_owned(),
            Self::Keyword { choices, .. } => choices.join(" or "),
            Self::Reference(_) => "\"query.sql\"".to_owned(),
            Self::Output(_) => format!("{} = N or name [type], ...", OutputContract::WIDTH_KEY),
            Self::Flag(name) => format!("{name} = true"),
            Self::KeyMap(name) => format!("{name} = (a -> b)"),
            Self::Inputs { first, .. } => format!("{}[ + ...]", first.syntax()),
            Self::Arrow(from, to) => format!("{} -> {}", from.syntax(), to.syntax()),
            Self::OptionalArrow(from, to) => format!("{}[ -> {}]", from.syntax(), to.syntax()),
        }
    }

    fn option_syntax(&self) -> String {
        match self {
            Self::Column(name) => format!("{name} = col"),
            Self::Columns(name) => format!("{name} = (a, b)"),
            Self::Keyword { field, .. } | Self::Reference(field) => {
                format!("{field} = {}", self.syntax())
            }
            Self::Output(_)
            | Self::Table { .. }
            | Self::TableColumn { .. }
            | Self::Flag(_)
            | Self::KeyMap(_)
            | Self::Inputs { .. }
            | Self::Arrow(..)
            | Self::OptionalArrow(..) => self.syntax(),
        }
    }

    pub(crate) fn fields(&self) -> Vec<&'static str> {
        match *self {
            Self::Table { table, schema } => vec![table, schema],
            Self::TableColumn { table, schema, column } => vec![table, schema, column],
            Self::Keyword { field: name, .. }
            | Self::Reference(name)
            | Self::Output(name)
            | Self::Column(name)
            | Self::Columns(name)
            | Self::Flag(name)
            | Self::KeyMap(name) => {
                vec![name]
            }
            Self::Inputs { first, rest } => [first.fields(), vec![rest]].concat(),
            Self::Arrow(from, to) | Self::OptionalArrow(from, to) => {
                [from.fields(), to.fields()].concat()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub struct SubjectFields {
    pub table: &'static str,
    pub schema: &'static str,
}

impl SubjectFields {
    pub const TABLE: Self = Self { table: "table", schema: "schema" };
    pub const CHILD: Self = Self { table: "child_table", schema: "child_schema" };
    pub const OUTPUT: Self = Self { table: "output_table", schema: "output_schema" };
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub struct Params {
    pub positional: &'static [Param],
    pub options: &'static [Param],
    pub subject: SubjectFields,
}

impl Params {
    #[must_use]
    pub fn syntax(&self, law: &str) -> String {
        let positional: Vec<String> = self.positional.iter().map(Param::syntax).collect();
        let options: Vec<String> =
            self.options.iter().map(|option| format!("[, {}]", option.option_syntax())).collect();
        format!("{law}({}{})", positional.join(", "), options.concat())
    }

    #[must_use]
    pub fn fields(&self, form: Form) -> Vec<&'static str> {
        let params = self.positional.iter().chain(self.options);
        let mut fields: Vec<&'static str> = params.flat_map(Param::fields).collect();
        match form {
            Form::Law => {}
            Form::Axiom => fields.extend([self.subject.table, self.subject.schema]),
        }
        fields
    }
}

#[cfg(test)]
mod tests {
    use super::{Form, Forms, Param, Params, SubjectFields};
    use crate::testing::law_params;

    const TABLE_AND_KEY_MAP: Params = Params {
        positional: &[Param::Table { table: "other_table", schema: "other_schema" }],
        options: &[Param::KeyMap("by"), Param::Flag("filtered")],
        subject: SubjectFields::TABLE,
    };

    const TABLE_TO_COLUMN: Param = Param::OptionalArrow(
        &Param::Table { table: "input_table", schema: "input_schema" },
        &Param::Column("output_column"),
    );

    const OPTIONAL_ARROW: Params = Params {
        positional: &[TABLE_TO_COLUMN],
        options: &[Param::Flag("filtered")],
        subject: SubjectFields::TABLE,
    };

    const ADDED: Params = Params {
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

    #[test]
    fn syntax_prints_each_kind() {
        let preserves_sum = Params { options: &[], ..law_params("preserves_sum") };
        assert_eq!(
            preserves_sum.syntax("preserves_sum"),
            "preserves_sum([input_schema.]input_table.input_column -> output_column)"
        );
        assert_eq!(
            law_params("foreign_key").syntax("foreign_key"),
            "foreign_key(child_column -> [parent_schema.]parent_table.parent_column)"
        );
        assert_eq!(
            TABLE_AND_KEY_MAP.syntax("law"),
            "law([other_schema.]other_table[, by = (a -> b)][, filtered = true])"
        );
        assert_eq!(
            OPTIONAL_ARROW.syntax("law"),
            "law([input_schema.]input_table[ -> output_column][, filtered = true])"
        );
        assert_eq!(
            OPTIONAL_ARROW.fields(Form::Axiom),
            ["input_table", "input_schema", "output_column", "filtered", "table", "schema"]
        );
        assert_eq!(
            ADDED.syntax("law"),
            "law([input_schema.]input_table.input_column[ + ...] -> output_column)"
        );
        let no_overlap = law_params("no_overlap");
        assert_eq!(no_overlap.fields(Form::Axiom), ["start", "end", "by", "table", "schema"]);
    }

    #[test]
    fn fields_follow_declared_order() {
        let preserves_sum = Params { options: &[], ..law_params("preserves_sum") };
        assert_eq!(law_params("unique").fields(Form::Law), ["columns", "nulls_distinct"]);
        assert_eq!(
            law_params("foreign_key").fields(Form::Axiom),
            [
                "child_column",
                "parent_table",
                "parent_schema",
                "parent_column",
                "child_table",
                "child_schema"
            ]
        );
        assert_eq!(
            preserves_sum.fields(Form::Law),
            ["input_table", "input_schema", "input_column", "output_column"]
        );
        assert_eq!(
            TABLE_AND_KEY_MAP.fields(Form::Law),
            ["other_table", "other_schema", "by", "filtered"]
        );
        assert_eq!(
            ADDED.fields(Form::Law),
            ["input_table", "input_schema", "input_column", "more_inputs", "output_column"]
        );
    }

    #[test]
    fn forms_has_and_form_prints_its_name() {
        assert!(Forms::Both.has(Form::Axiom));
        assert!(Forms::Both.has(Form::Law));
        assert!(!Forms::Law.has(Form::Axiom));
        assert!(!Forms::Axiom.has(Form::Law));
        assert_eq!(Form::Axiom.to_string(), "axiom");
    }
}
