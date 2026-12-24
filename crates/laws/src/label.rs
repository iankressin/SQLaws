use sqlws_ir::{ClaimLabel, ColumnName, TableName};

use crate::call::{Args, Call, KeyPairs};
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
            Param::Keyword { field, .. } => Ok(Some(self.args.keyword(field)?.to_owned())),
            Param::Reference(field) => {
                let name = self.args.reference(field)?;
                Ok(Some(format!("\"{}\"", name.replace('"', "\"\""))))
            }
            Param::Output(field) => Ok(Some(self.args.output(field)?.to_string())),
            Param::Predicate(field) => Ok(Some(self.args.predicate(field)?.to_string())),
            Param::Flag(field) => Ok(self.args.flag(field)?.then(|| format!("{field} = true"))),
            Param::KeyMap(field) => {
                let pairs = self.args.key_map(field)?;
                Ok(key_list(&pairs).map(|keys| format!("{field} = {keys}")))
            }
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
                let columns = self.args.optional_columns(field)?.unwrap_or_default();
                let unmapped_keys: KeyPairs =
                    columns.into_iter().map(|column| (column.clone(), column)).collect();
                Ok(key_list(&unmapped_keys).map(|list| format!("{field} = {list}")))
            }
            Param::Keyword { field, .. } | Param::Reference(field) | Param::Predicate(field) => {
                if self.call.get(field).is_none() {
                    return Ok(None);
                }
                Ok(self.part(param)?.map(|value| format!("{field} = {value}")))
            }
            Param::Output(_)
            | Param::Flag(_)
            | Param::KeyMap(_)
            | Param::Table { .. }
            | Param::TableColumn { .. }
            | Param::Arrow(..)
            | Param::OptionalArrow(..) => self.part(param),
        }
    }

    fn subject_column(&self, column: &ColumnName) -> String {
        self.on().map_or_else(|| column.to_string(), |table| format!("{table}.{column}"))
    }

    fn table(&mut self, table: &'static str, schema: &'static str) -> Result<String, LawError> {
        let reference = self.args.table(table, schema)?;
        let relation = self.site.host.relation(&reference)?;
        Ok(relation.table().map_or_else(|| reference.to_string(), ToString::to_string))
    }

    fn on(&self) -> Option<&TableName> {
        match self.site.form {
            Form::Law => None,
            Form::Axiom => self.site.subject.table(),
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
    if input == output { input.to_string() } else { format!("{input} -> {output}") }
}

#[cfg(test)]
mod tests {
    use super::label;
    use crate::call::{Call, Value};
    use crate::params::{Form, Param, Params, SubjectFields};
    use crate::sql_text::SqlText;
    use crate::testing::{fixture, law};

    const LAW: Form = Form::Law;
    const AXIOM: Form = Form::Axiom;

    const MAPPED: Params = Params {
        positional: &[Param::Arrow(&Param::Column("from"), &Param::Column("to"))],
        options: &[Param::Flag("flag"), Param::KeyMap("by")],
        subject: SubjectFields::TABLE,
    };

    fn flagged(call: &Call, field: &str) -> Call {
        call.clone().with(field, Value::Flag(true))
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
        let mapped = Call::new(law("mapped"))
            .with("from", Value::column("a"))
            .with("to", Value::column("b"));
        let by = |pairs: &[(&str, &str)]| mapped.clone().with("by", Value::pairs(pairs));
        let (two_pairs, one_pair) = (by(&[("a", "x"), ("b", "b")]), by(&[("a", "x")]));
        let axiom = "mapped(public.t.a -> public.t.b, flag = true, by = (a -> x))";
        let cases = [
            (LAW, &mapped, "mapped(a -> b)"),
            (LAW, &by(&[]), "mapped(a -> b)"),
            (LAW, &two_pairs, "mapped(a -> b, by = (a -> x, b))"),
            (LAW, &one_pair, "mapped(a -> b, by = (a -> x))"),
            (LAW, &by(&[("b", "b")]), "mapped(a -> b, by = b)"),
            (LAW, &flagged(&mapped, "flag"), "mapped(a -> b, flag = true)"),
            (LAW, &flagged(&two_pairs, "flag"), "mapped(a -> b, flag = true, by = (a -> x, b))"),
            (AXIOM, &flagged(&one_pair, "flag"), axiom),
        ];
        assert_printed(&MAPPED, &cases);
    }

    #[test]
    fn label_prints_a_condition_as_written() {
        const CONDITION: Params = Params {
            positional: &[Param::Predicate("condition")],
            options: &[Param::Predicate("also")],
            subject: SubjectFields::TABLE,
        };
        let sql = |text: &str| Value::Predicate(SqlText::new(text).unwrap());
        let one = Call::new(law("rows")).with("condition", sql("a > 0"));
        let two = one.clone().with("also", sql("\"b\" < 9"));
        let cases = [
            (LAW, &one, "rows(a > 0)"),
            (AXIOM, &one, "rows(a > 0)"),
            (LAW, &two, "rows(a > 0, also = \"b\" < 9)"),
        ];
        assert_printed(&CONDITION, &cases);
    }
}
