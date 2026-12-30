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

/// The error for SQL that declares no law, with the first law's example as the line to add.
pub(crate) fn no_law_directive() -> FrontendError {
    match directive_help().map(|help| help.into_iter().next()) {
        Ok(Some(DirectiveHelp { example, .. })) => FrontendError::NoLawDirective { example },
        Ok(None) => FrontendError::NoLawsDeclared,
        Err(error) => error,
    }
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
            Param::Reference(_) => self.identifier("\"prior.sql\""),
            Param::Keyword { choices, .. } => {
                if let Some(word) = choices.first() {
                    self.identifier(word);
                }
            }
            Param::Output(_) => {
                self.identifier("order_id");
                self.example.push_str(" integer, ");
                self.identifier("amount");
                self.example.push_str(" numeric(12, 2)");
            }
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
