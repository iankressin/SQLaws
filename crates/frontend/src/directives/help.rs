use sqlws_ir::LawName;
use sqlws_laws::{Param, doc, params};

use super::directive_laws;
use crate::error::{FrontendError, law_error};
use crate::span::TextSpan;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectiveHelp {
    pub name: LawName,
    pub meaning: &'static str,
    pub signature: String,
    pub example: String,
    #[doc = "Byte spans of editable identifiers within `example`, in insertion order."]
    pub arguments: Vec<TextSpan>,
}

#[doc = "Returns help for query laws in [`directive_laws`] order."]
#[doc = ""]
#[doc = "# Errors"]
#[doc = "Returns [`FrontendError`] if a query law is missing from the registry."]
pub fn directive_help() -> Result<Vec<DirectiveHelp>, FrontendError> {
    directive_laws().into_iter().map(DirectiveHelp::new).collect()
}

impl DirectiveHelp {
    fn new(name: LawName) -> Result<Self, FrontendError> {
        let doc = doc(&name).map_err(|error| law_error(error, None))?;
        let params = params(&name).map_err(|error| law_error(error, None))?;
        let mut help = Self {
            name,
            meaning: doc.meaning,
            signature: params.syntax(doc.name),
            example: format!("{}(", doc.name),
            arguments: Vec::new(),
        };
        for (index, param) in params.positional.iter().enumerate() {
            if index > 0 {
                help.example.push_str(", ");
            }
            help.push_param(param);
        }
        help.example.push(')');
        Ok(help)
    }

    fn push_param(&mut self, param: &Param) {
        match *param {
            Param::Table { .. } => self.identifier("orders"),
            Param::TableColumn { .. } => {
                self.identifier("orders");
                self.example.push('.');
                self.identifier("amount");
            }
            Param::Column("start") => self.identifier("open_time"),
            Param::Column("end") => self.identifier("close_time"),
            Param::Column("output_column") => self.identifier("total_amount"),
            Param::Column(_) => self.identifier("amount"),
            Param::Columns(_) | Param::KeyMap(_) => self.identifier("order_id"),
            Param::Flag(_) => self.example.push_str("true"),
            Param::Arrow(from, to) => {
                self.push_param(from);
                self.example.push_str(" -> ");
                self.push_param(to);
            }
            Param::OptionalArrow(from, _) => self.push_param(from),
        }
    }

    fn identifier(&mut self, text: &str) {
        self.arguments.push(TextSpan { offset: self.example.len(), len: text.len() });
        self.example.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::LawName;

    use crate::{directive_help, directive_laws, parse_sql_directives};

    #[test]
    fn help_tracks_directive_laws() {
        let help = directive_help().unwrap();
        let names: Vec<_> = help.iter().map(|item| item.name.clone()).collect();
        assert_eq!(names, directive_laws());
        assert!(!names.contains(&LawName::new("foreign_key")));
        let unique = help.iter().find(|item| item.name.as_str() == "unique").unwrap();
        assert_eq!(unique.signature, "unique(columns[, nulls_distinct = true])");

        let table = sqlws_laws::readme_table();
        for item in help {
            let row = format!("| `-- @law {}` | {} |", item.signature, item.meaning);
            assert!(table.lines().any(|line| line == row), "{}", item.name);
        }
    }

    #[test]
    fn examples_parse() {
        for item in directive_help().unwrap() {
            assert!(parse_sql_directives(&format!("-- @law {}", item.example)).is_ok(), "{item:?}");
        }
    }

    #[test]
    fn examples_mark_only_required_identifiers() {
        let help = directive_help().unwrap();
        let cases: [(&str, &[&str]); 8] = [
            ("unique(order_id)", &["order_id"]),
            ("not_null(amount)", &["amount"]),
            ("preserves_sum(orders.amount -> total_amount)", &["orders", "amount", "total_amount"]),
            ("preserves_count(orders)", &["orders"]),
            ("no_overlap(open_time, close_time)", &["open_time", "close_time"]),
            ("at_most_once(orders)", &["orders"]),
            ("at_least_once(orders)", &["orders"]),
            ("finite(amount)", &["amount"]),
        ];
        for (example, expected) in cases {
            let item = help.iter().find(|item| item.example == example).expect(example);
            let identifiers: Vec<_> = item
                .arguments
                .iter()
                .map(|span| &example[span.offset..span.offset + span.len])
                .collect();
            assert_eq!(identifiers, expected, "{example}");
        }
    }
}
