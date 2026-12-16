use std::fmt;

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
    Table { table: &'static str, schema: &'static str },
    TableColumn { table: &'static str, schema: &'static str, column: &'static str },
    Column(&'static str),
    Columns(&'static str),
    Flag(&'static str),
    KeyMap(&'static str),
    Arrow(&'static Param, &'static Param),
    OptionalArrow(&'static Param, &'static Param),
}

impl Param {
    fn syntax(&self) -> String {
        match self {
            Self::Table { table, schema } => format!("[{schema}.]{table}"),
            Self::TableColumn { table, schema, column } => format!("[{schema}.]{table}.{column}"),
            Self::Column(name) | Self::Columns(name) => (*name).to_owned(),
            Self::Flag(name) => format!("{name} = true"),
            Self::KeyMap(name) => format!("{name} = (a -> b)"),
            Self::Arrow(from, to) => format!("{} -> {}", from.syntax(), to.syntax()),
            Self::OptionalArrow(from, to) => format!("{}[ -> {}]", from.syntax(), to.syntax()),
        }
    }

    fn option_syntax(&self) -> String {
        match self {
            Self::Column(name) => format!("{name} = col"),
            Self::Columns(name) => format!("{name} = (a, b)"),
            Self::Table { .. }
            | Self::TableColumn { .. }
            | Self::Flag(_)
            | Self::KeyMap(_)
            | Self::Arrow(..)
            | Self::OptionalArrow(..) => self.syntax(),
        }
    }

    pub(crate) fn fields(&self) -> Vec<&'static str> {
        let mut fields = Vec::new();
        self.push_fields(&mut fields);
        fields
    }

    fn push_fields(&self, fields: &mut Vec<&'static str>) {
        match *self {
            Self::Table { table, schema } => fields.extend([table, schema]),
            Self::TableColumn { table, schema, column } => fields.extend([table, schema, column]),
            Self::Column(name) | Self::Columns(name) | Self::Flag(name) | Self::KeyMap(name) => {
                fields.push(name);
            }
            Self::Arrow(from, to) | Self::OptionalArrow(from, to) => {
                from.push_fields(fields);
                to.push_fields(fields);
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
        let mut text = format!("{law}({}", positional.join(", "));
        for option in self.options {
            text.push_str("[, ");
            text.push_str(&option.option_syntax());
            text.push(']');
        }
        text.push(')');
        text
    }

    #[must_use]
    pub fn fields(&self, form: Form) -> Vec<&'static str> {
        let mut fields = Vec::new();
        for param in self.positional.iter().chain(self.options) {
            param.push_fields(&mut fields);
        }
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

    const UNIQUE: Params = Params {
        positional: &[Param::Columns("columns")],
        options: &[Param::Flag("nulls_distinct")],
        subject: SubjectFields::TABLE,
    };

    const NOT_NULL: Params = Params {
        positional: &[Param::Column("column")],
        options: &[],
        subject: SubjectFields::TABLE,
    };

    const PRESERVES_SUM: Params = Params {
        positional: &[Param::Arrow(
            &Param::TableColumn {
                table: "input_table",
                schema: "input_schema",
                column: "input_column",
            },
            &Param::Column("output_column"),
        )],
        options: &[],
        subject: SubjectFields::OUTPUT,
    };

    const FOREIGN_KEY: Params = Params {
        positional: &[Param::Arrow(
            &Param::Column("child_column"),
            &Param::TableColumn {
                table: "parent_table",
                schema: "parent_schema",
                column: "parent_column",
            },
        )],
        options: &[],
        subject: SubjectFields::CHILD,
    };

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

    const RANGES: Params = Params {
        positional: &[Param::Column("start"), Param::Column("end")],
        options: &[Param::Columns("by")],
        subject: SubjectFields::TABLE,
    };

    #[test]
    fn syntax_prints_each_kind() {
        assert_eq!(UNIQUE.syntax("unique"), "unique(columns[, nulls_distinct = true])");
        assert_eq!(NOT_NULL.syntax("not_null"), "not_null(column)");
        assert_eq!(
            PRESERVES_SUM.syntax("preserves_sum"),
            "preserves_sum([input_schema.]input_table.input_column -> output_column)"
        );
        assert_eq!(
            FOREIGN_KEY.syntax("foreign_key"),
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
        assert_eq!(RANGES.syntax("no_overlap"), "no_overlap(start, end[, by = (a, b)])");
        assert_eq!(RANGES.fields(Form::Axiom), ["start", "end", "by", "table", "schema"]);
    }

    #[test]
    fn fields_follow_declared_order() {
        assert_eq!(UNIQUE.fields(Form::Law), ["columns", "nulls_distinct"]);
        assert_eq!(UNIQUE.fields(Form::Axiom), ["columns", "nulls_distinct", "table", "schema"]);
        assert_eq!(
            FOREIGN_KEY.fields(Form::Axiom),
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
            PRESERVES_SUM.fields(Form::Law),
            ["input_table", "input_schema", "input_column", "output_column"]
        );
        assert_eq!(
            TABLE_AND_KEY_MAP.fields(Form::Law),
            ["other_table", "other_schema", "by", "filtered"]
        );
        assert_eq!(TABLE_TO_COLUMN.fields(), ["input_table", "input_schema", "output_column"]);
    }

    #[test]
    fn forms_has_and_form_prints_its_name() {
        assert!(Forms::Both.has(Form::Axiom));
        assert!(Forms::Both.has(Form::Law));
        assert!(!Forms::Law.has(Form::Axiom));
        assert!(!Forms::Axiom.has(Form::Law));
        assert_eq!(Form::Law.to_string(), "law");
        assert_eq!(Form::Axiom.to_string(), "axiom");
    }
}
