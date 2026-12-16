use sqlws_ir::{ClaimLabel, ColumnName, TableName};

use crate::call::{Args, Call};
use crate::law::LawError;
use crate::params::{Form, Param, Params};
use crate::site::Site;

pub(crate) fn label(params: &Params, call: &Call, site: &Site<'_>) -> Result<ClaimLabel, LawError> {
    let mut printer = Printer { args: Args::new(call), call, site: *site };
    let mut parts = Vec::new();
    for param in params.positional {
        parts.extend(printer.part(param)?);
    }
    for param in params.options {
        parts.extend(printer.option_part(param)?);
    }
    Ok(ClaimLabel {
        law: call.law().clone(),
        text: format!("{}({})", call.law(), parts.join(", ")),
        part_of: None,
        on: printer.on().cloned(),
    })
}

struct Printer<'a, 's> {
    args: Args<'a>,
    call: &'a Call,
    site: Site<'s>,
}

impl Printer<'_, '_> {
    fn part(&mut self, param: &Param) -> Result<Option<String>, LawError> {
        match *param {
            Param::Column(field) => {
                let column = self.args.column(field)?;
                Ok(Some(self.subject_column(&column)))
            }
            Param::Columns(field) => {
                let columns = self.args.columns(field)?;
                let printed: Vec<String> =
                    columns.iter().map(|column| self.subject_column(column)).collect();
                Ok(Some(printed.join(", ")))
            }
            Param::Flag(field) => Ok(self.args.flag(field)?.then(|| format!("{field} = true"))),
            Param::KeyMap(field) => self.key_map(field),
            Param::Table { table, schema } => self.table(table, schema).map(Some),
            Param::TableColumn { table, schema, column } => {
                let table = self.table(table, schema)?;
                Ok(Some(format!("{table}.{}", self.args.column(column)?)))
            }
            Param::Arrow(left, right) => {
                let left = self.part(left)?.unwrap_or_default();
                let right = self.part(right)?.unwrap_or_default();
                Ok(Some(format!("{left} -> {right}")))
            }
            Param::OptionalArrow(from, to) => {
                let from = self.part(from)?.unwrap_or_default();
                if !to.fields().iter().any(|field| self.call.get(field).is_some()) {
                    return Ok(Some(from));
                }
                let to = self.part(to)?.unwrap_or_default();
                Ok(Some(format!("{from} -> {to}")))
            }
        }
    }

    fn option_part(&mut self, param: &Param) -> Result<Option<String>, LawError> {
        match *param {
            Param::Column(field) => {
                Ok(self.args.optional_column(field)?.map(|column| format!("{field} = {column}")))
            }
            Param::Columns(field) => {
                let columns = self.args.optional_columns(field)?;
                Ok(column_option(&columns).map(|list| format!("{field} = {list}")))
            }
            Param::Flag(_)
            | Param::KeyMap(_)
            | Param::Table { .. }
            | Param::TableColumn { .. }
            | Param::Arrow(..)
            | Param::OptionalArrow(..) => self.part(param),
        }
    }

    fn subject_column(&self, column: &ColumnName) -> String {
        match self.on() {
            Some(table) => format!("{table}.{column}"),
            None => column.to_string(),
        }
    }

    fn table(&mut self, table: &'static str, schema: &'static str) -> Result<String, LawError> {
        let reference = self.args.table(table, schema)?;
        let relation = self.site.host.relation(&reference)?;
        Ok(relation.table().map_or_else(|| reference.to_string(), ToString::to_string))
    }

    fn key_map(&mut self, field: &'static str) -> Result<Option<String>, LawError> {
        let pairs = self.args.key_map(field)?;
        Ok(key_list(&pairs).map(|keys| format!("{field} = {keys}")))
    }

    fn on(&self) -> Option<&TableName> {
        match self.site.form {
            Form::Law => None,
            Form::Axiom => self.site.subject.table(),
        }
    }
}

fn column_option(columns: &[ColumnName]) -> Option<String> {
    match columns {
        [] => None,
        [only] => Some(only.to_string()),
        [..] => {
            let names: Vec<String> = columns.iter().map(ToString::to_string).collect();
            Some(format!("({})", names.join(", ")))
        }
    }
}

fn key_list(pairs: &[(ColumnName, ColumnName)]) -> Option<String> {
    let keys: Vec<String> = pairs.iter().map(|(input, output)| key(input, output)).collect();
    match pairs {
        [] => None,
        [(input, output)] if input == output => Some(input.to_string()),
        [..] => Some(format!("({})", keys.join(", "))),
    }
}

fn key(input: &ColumnName, output: &ColumnName) -> String {
    if input == output {
        return input.to_string();
    }
    format!("{input} -> {output}")
}

#[cfg(test)]
mod tests {
    use sqlws_ir::LawName;

    use super::label;
    use crate::call::{Call, Value};
    use crate::params::{Form, Param, Params, SubjectFields};
    use crate::testing::fixture;

    const MAPPED: Params = Params {
        positional: &[Param::Arrow(&Param::Column("from"), &Param::Column("to"))],
        options: &[Param::Flag("flag"), Param::KeyMap("by")],
        subject: SubjectFields::TABLE,
    };

    const COUNTED: Params = Params {
        positional: &[Param::OptionalArrow(
            &Param::Table { table: "input_table", schema: "input_schema" },
            &Param::Column("output_column"),
        )],
        options: &[Param::Flag("filtered")],
        subject: SubjectFields::OUTPUT,
    };

    const RANGES: Params = Params {
        positional: &[Param::Column("start"), Param::Column("end")],
        options: &[Param::Columns("by")],
        subject: SubjectFields::TABLE,
    };

    fn two_columns(law: &str, first: &str, second: &str, by: Option<Value>) -> Call {
        let call = Call::new(LawName::new(law))
            .with(first, Value::column("a"))
            .with(second, Value::column("b"));
        match by {
            Some(by) => call.with("by", by),
            None => call,
        }
    }

    fn mapped(by: Option<Value>) -> Call {
        two_columns("mapped", "from", "to", by)
    }

    fn ranges(by: Option<Value>) -> Call {
        two_columns("no_overlap", "start", "end", by)
    }

    fn flagged(call: Call, field: &str) -> Call {
        call.with(field, Value::Flag(true))
    }

    fn assert_printed(params: &Params, cases: &[(Form, &Call, &str)]) {
        let t = fixture(&["t: a int, b int"], "t");
        for &(form, call, expected) in cases {
            let printed = t.site(form, |site| label(params, call, site).unwrap().text);
            assert_eq!(printed, expected, "{form}: {call:?}");
        }
    }

    #[test]
    fn label_prints_arrows_flags_and_key_maps() {
        let by = Value::pairs(&[("a", "x"), ("b", "b")]);
        let one_pair = Some(Value::pairs(&[("a", "x")]));
        assert_printed(
            &MAPPED,
            &[
                (Form::Law, &mapped(None), "mapped(a -> b)"),
                (Form::Law, &mapped(Some(Value::pairs(&[]))), "mapped(a -> b)"),
                (Form::Law, &mapped(Some(by.clone())), "mapped(a -> b, by = (a -> x, b))"),
                (Form::Law, &mapped(one_pair.clone()), "mapped(a -> b, by = (a -> x))"),
                (Form::Law, &mapped(Some(Value::pairs(&[("b", "b")]))), "mapped(a -> b, by = b)"),
                (Form::Law, &flagged(mapped(None), "flag"), "mapped(a -> b, flag = true)"),
                (
                    Form::Law,
                    &flagged(mapped(Some(by)), "flag"),
                    "mapped(a -> b, flag = true, by = (a -> x, b))",
                ),
                (
                    Form::Axiom,
                    &flagged(mapped(one_pair), "flag"),
                    "mapped(public.t.a -> public.t.b, flag = true, by = (a -> x))",
                ),
            ],
        );
    }

    #[test]
    fn label_prints_an_optional_arrow_with_and_without_its_target() {
        let counted = Call::new(LawName::new("law")).with("input_table", Value::table("t"));
        let target = counted.clone().with("output_column", Value::column("b"));
        assert_printed(
            &COUNTED,
            &[
                (Form::Law, &counted, "law(public.t)"),
                (Form::Law, &target, "law(public.t -> b)"),
                (
                    Form::Law,
                    &flagged(counted.clone(), "filtered"),
                    "law(public.t, filtered = true)",
                ),
                (Form::Axiom, &target, "law(public.t -> public.t.b)"),
                (Form::Axiom, &counted, "law(public.t)"),
            ],
        );
    }

    #[test]
    fn label_prints_columns_options_unqualified_in_both_forms() {
        let cases = [
            (None, "no_overlap(a, b)", "no_overlap(public.t.a, public.t.b)"),
            (Some(Value::columns(&[])), "no_overlap(a, b)", "no_overlap(public.t.a, public.t.b)"),
            (
                Some(Value::columns(&["a"])),
                "no_overlap(a, b, by = a)",
                "no_overlap(public.t.a, public.t.b, by = a)",
            ),
            (
                Some(Value::columns(&["a", "b"])),
                "no_overlap(a, b, by = (a, b))",
                "no_overlap(public.t.a, public.t.b, by = (a, b))",
            ),
        ];
        for (by, law, axiom) in cases {
            let call = ranges(by);
            assert_printed(&RANGES, &[(Form::Law, &call, law), (Form::Axiom, &call, axiom)]);
        }
    }
}
