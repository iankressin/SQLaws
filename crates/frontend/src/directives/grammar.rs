use std::collections::BTreeMap;

use sqlws_ir::{ColumnName, LawName, NumericTypmodError, RelationName, SchemaName};
use sqlws_laws::{Call, Input, OutputContract, Param, Params, TableRef, Value};

use super::directive_laws;
use super::scan::closing_quote;
use super::split_bare_word;
use crate::directives::DirectiveContext;

mod output;

const DIRECTIVE_WHITESPACE: [char; 3] = [' ', '\t', '\n'];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Token {
    Open,
    Close,
    Comma,
    Dot,
    Arrow,
    Equals,
    Plus,
}

impl Token {
    const fn text(self) -> &'static str {
        match self {
            Self::Open => "(",
            Self::Close => ")",
            Self::Comma => ",",
            Self::Dot => ".",
            Self::Arrow => "->",
            Self::Equals => "=",
            Self::Plus => "+",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum GrammarError {
    #[error("unknown law `{law}`; expected {laws}", laws = law_list())]
    UnknownLaw { law: LawName },
    #[error("expected law kind ({laws})", laws = law_list())]
    MissingLaw,
    #[error("expected identifier")]
    ExpectedIdentifier,
    #[error("quoted identifier cannot be empty")]
    EmptyQuotedIdentifier,
    #[error("unterminated quoted identifier")]
    UnterminatedQuotedIdentifier,
    #[error("expected `{}`", .0.text())]
    Expected(Token),
    #[error("invalid `{field}` value `{value}`; expected `true` or `false`")]
    InvalidFlag { field: &'static str, value: String },
    #[error("expected `true` or `false` for `{field}`")]
    MissingFlag { field: &'static str },
    #[error("expected a positive integer for `{}`", OutputContract::WIDTH_KEY)]
    InvalidWidth,
    #[error("expected a double-quoted query path such as \"prior.sql\"")]
    ExpectedReference,
    #[error("expected {}", alternatives(.0))]
    ExpectedKeyword(&'static [&'static str]),
    #[error("give a type for every output column or omit all types")]
    MixedOutputTypes,
    #[error(
        "unsupported output type `{0}`. Supported types are `integer` (`int`, `bigint`, `int8`, \
         `smallint`, `int2`, `int4`), `text` (`varchar`), `boolean` (`bool`), `date`, `timestamp`, \
         `timestamptz`, and `numeric` (`decimal`)"
    )]
    UnsupportedOutputType(String),
    #[error("`varchar(n)` is unsupported. Use `varchar` or `text`")]
    UnsupportedVarcharLength,
    #[error("expected an unsigned integer precision")]
    InvalidPrecision,
    #[error("expected an integer scale")]
    InvalidScale,
    #[error(transparent)]
    InvalidTypmod(#[from] NumericTypmodError),
    #[error("`{law}` needs `{field}`")]
    MissingArgument { law: LawName, field: &'static str },
    #[error("too many arguments for `{law}`")]
    TooManyArguments { law: LawName },
    #[error("positional argument after an option")]
    PositionalAfterOption,
    #[error("`{field}` is given twice")]
    RepeatedOption { field: &'static str },
    #[error("`{law}` takes no option `{key}`")]
    UnknownOption { law: LawName, key: String },
    #[error(
        "catalog-qualified table name is not supported; expected table.column or schema.table.column"
    )]
    CatalogQualifiedColumn,
    #[error("catalog-qualified table name is not supported; expected table or schema.table")]
    CatalogQualifiedTable,
    #[error("cross-catalog reference in directive")]
    CrossCatalog,
    #[error("unexpected trailing token `{0}`")]
    TrailingToken(String),
}

fn alternatives(choices: &[&str]) -> String {
    let quoted: Vec<_> = choices.iter().map(|word| format!("`{word}`")).collect();
    match quoted.split_last() {
        None => "a keyword".to_owned(),
        Some((last, [])) => last.clone(),
        Some((last, [first])) => format!("{first} or {last}"),
        Some((last, rest)) => format!("{}, or {last}", rest.join(", ")),
    }
}

fn law_list() -> String {
    let names = directive_laws();
    alternatives(&names.iter().map(LawName::as_str).collect::<Vec<_>>())
}

pub(super) fn parse_args(
    context: DirectiveContext<'_>,
    law: &LawName,
    params: &Params,
    text: &str,
) -> Result<Call, GrammarError> {
    let mut reader = Reader {
        law,
        params,
        cursor: Cursor { context, rest: text },
        values: BTreeMap::new(),
        filled: 0,
        remaining_columns: None,
        saw_option: false,
    };
    reader.arguments()?;
    reader.finish()
}

struct Reader<'a> {
    law: &'a LawName,
    params: &'a Params,
    cursor: Cursor<'a>,
    values: BTreeMap<&'static str, Value>,
    filled: usize,
    remaining_columns: Option<(&'static str, Vec<ColumnName>)>,
    saw_option: bool,
}

impl Reader<'_> {
    fn arguments(&mut self) -> Result<(), GrammarError> {
        self.cursor.token(Token::Open)?;
        if self.cursor.eat(Token::Close) {
            return Ok(());
        }
        self.argument()?;
        while self.cursor.list_continues()? {
            self.argument()?;
        }
        Ok(())
    }

    fn argument(&mut self) -> Result<(), GrammarError> {
        if matches!(self.params.positional.get(self.filled), Some(Param::Output(_))) {
            self.positional()?;
            self.cursor.skip_whitespace();
            if self.params.options.is_empty() && !self.cursor.rest.starts_with(Token::Close.text())
            {
                return Err(GrammarError::Expected(Token::Close));
            }
            return Ok(());
        }
        if let Some(key) = self.cursor.option_key() {
            self.saw_option = true;
            return self.option(key);
        }
        if self.saw_option {
            self.cursor.ident()?;
            return Err(GrammarError::PositionalAfterOption);
        }
        self.positional()
    }

    fn positional(&mut self) -> Result<(), GrammarError> {
        if let Some((_, columns)) = &mut self.remaining_columns {
            columns.push(self.cursor.column()?);
            return Ok(());
        }
        let Some(param) = self.params.positional.get(self.filled) else {
            return Err(GrammarError::TooManyArguments { law: self.law.clone() });
        };
        self.filled += 1;
        if let Param::Columns(field) = *param {
            self.remaining_columns = Some((field, vec![self.cursor.column()?]));
            return Ok(());
        }
        self.value(param)
    }

    fn option(&mut self, key: &str) -> Result<(), GrammarError> {
        let Some(param) = self.params.options.iter().find(|param| first_field(param) == key) else {
            return Err(GrammarError::UnknownOption { law: self.law.clone(), key: key.to_owned() });
        };
        let field = first_field(param);
        if self.values.contains_key(field) {
            return Err(GrammarError::RepeatedOption { field });
        }
        self.value(param)
    }

    fn value(&mut self, param: &Param) -> Result<(), GrammarError> {
        let (field, value) = match *param {
            Param::Column(field) => (field, Value::Column(self.cursor.column()?)),
            Param::Columns(field) => (field, Value::Columns(self.cursor.column_list()?)),
            Param::Reference(field) => (field, Value::Reference(self.cursor.reference()?)),
            Param::Keyword { field, choices } => {
                (field, Value::Keyword(self.cursor.keyword(choices)?))
            }
            Param::Output(field) => {
                (field, Value::Output(self.cursor.output(self.law, self.params.options)?))
            }
            Param::Flag(field) => (field, Value::Flag(self.cursor.flag(field)?)),
            Param::KeyMap(field) => (field, Value::Pairs(self.cursor.key_map()?)),
            Param::Table { table, schema } => {
                let reference = self.cursor.table()?;
                self.put_table(table, schema, reference);
                return Ok(());
            }
            Param::TableColumn { table, schema, column } => {
                let (reference, name) = self.cursor.table_column()?;
                self.put_table(table, schema, reference);
                (column, Value::Column(name))
            }
            Param::Inputs { first, rest } => {
                self.value(first)?;
                let mut more = Vec::new();
                while self.cursor.eat(Token::Plus) {
                    more.push(self.cursor.input(first)?);
                }
                if more.is_empty() {
                    return Ok(());
                }
                (rest, Value::Inputs(more))
            }
            Param::Arrow(from, to) => {
                self.value(from)?;
                self.cursor.token(Token::Arrow)?;
                return self.value(to);
            }
            Param::OptionalArrow(from, to) => {
                self.value(from)?;
                if self.cursor.eat(Token::Arrow) {
                    self.value(to)?;
                }
                return Ok(());
            }
        };
        self.values.insert(field, value);
        Ok(())
    }

    fn put_table(&mut self, table: &'static str, schema: &'static str, reference: TableRef) {
        self.values.insert(table, Value::Table(reference.name));
        if let Some(name) = reference.schema {
            self.values.insert(schema, Value::Schema(name));
        }
    }

    fn finish(mut self) -> Result<Call, GrammarError> {
        if let Some((field, columns)) = self.remaining_columns.take() {
            self.values.insert(field, Value::Columns(columns));
        }
        if let Some(Param::Keyword { choices, .. }) = self.params.positional.get(self.filled) {
            return Err(GrammarError::ExpectedKeyword(choices));
        }
        if let Some(field) = self.params.positional.get(self.filled).map(first_field) {
            return Err(GrammarError::MissingArgument { law: self.law.clone(), field });
        }
        self.cursor.skip_whitespace();
        if !self.cursor.rest.is_empty() {
            return Err(GrammarError::TrailingToken(self.cursor.rest.to_owned()));
        }
        let call = Call::new(self.law.clone());
        Ok(self.values.into_iter().fold(call, |call, (field, value)| call.with(field, value)))
    }
}

const fn first_field(param: &Param) -> &'static str {
    match *param {
        Param::Table { table, .. } | Param::TableColumn { table, .. } => table,
        Param::Column(name)
        | Param::Columns(name)
        | Param::Output(name)
        | Param::Reference(name)
        | Param::Keyword { field: name, .. }
        | Param::Flag(name)
        | Param::KeyMap(name) => name,
        Param::Inputs { first: param, .. }
        | Param::Arrow(param, _)
        | Param::OptionalArrow(param, _) => first_field(param),
    }
}

struct Cursor<'a> {
    context: DirectiveContext<'a>,
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn keyword(&mut self, choices: &'static [&'static str]) -> Result<&'static str, GrammarError> {
        self.skip_whitespace();
        let word = self.bare_word().ok_or(GrammarError::ExpectedKeyword(choices))?;
        choices
            .iter()
            .copied()
            .find(|&choice| choice == word)
            .ok_or(GrammarError::ExpectedKeyword(choices))
    }

    fn reference(&mut self) -> Result<String, GrammarError> {
        self.skip_whitespace();
        let Some(quoted) = self.rest.strip_prefix('"') else {
            return Err(GrammarError::ExpectedReference);
        };
        self.quoted_text(quoted).map_err(|_| GrammarError::ExpectedReference)
    }

    fn column(&mut self) -> Result<ColumnName, GrammarError> {
        self.ident().map(ColumnName::new)
    }

    fn column_list(&mut self) -> Result<Vec<ColumnName>, GrammarError> {
        if !self.eat(Token::Open) {
            return Ok(vec![self.column()?]);
        }
        let mut columns = vec![self.column()?];
        while self.list_continues()? {
            columns.push(self.column()?);
        }
        Ok(columns)
    }

    fn key_map(&mut self) -> Result<Vec<(ColumnName, ColumnName)>, GrammarError> {
        if !self.eat(Token::Open) {
            let column = self.column()?;
            return Ok(vec![(column.clone(), column)]);
        }
        let mut pairs = vec![self.key_pair()?];
        while self.list_continues()? {
            pairs.push(self.key_pair()?);
        }
        Ok(pairs)
    }

    fn key_pair(&mut self) -> Result<(ColumnName, ColumnName), GrammarError> {
        let from = self.column()?;
        if !self.eat(Token::Arrow) {
            return Ok((from.clone(), from));
        }
        Ok((from, self.column()?))
    }

    fn list_continues(&mut self) -> Result<bool, GrammarError> {
        if self.eat(Token::Close) {
            return Ok(false);
        }
        self.token(Token::Comma).map_err(|_| GrammarError::Expected(Token::Close))?;
        Ok(true)
    }

    fn flag(&mut self, field: &'static str) -> Result<bool, GrammarError> {
        self.skip_whitespace();
        match self.bare_word() {
            Some("true") => Ok(true),
            Some("false") => Ok(false),
            Some(other) => Err(GrammarError::InvalidFlag { field, value: other.to_owned() }),
            None => Err(GrammarError::MissingFlag { field }),
        }
    }

    fn table(&mut self) -> Result<TableRef, GrammarError> {
        match self.dotted_name(2)?.as_slice() {
            [table] => Ok(table_ref(None, table)),
            [schema, table] => Ok(table_ref(Some(schema.as_str()), table)),
            [catalog, schema, table] if self.context.catalog.is_some() => {
                self.check_catalog(catalog)?;
                Ok(table_ref(Some(schema.as_str()), table))
            }
            [] | [_, _, _, ..] => Err(GrammarError::CatalogQualifiedTable),
        }
    }

    fn table_column(&mut self) -> Result<(TableRef, ColumnName), GrammarError> {
        match self.dotted_name(3)?.as_slice() {
            [_] => Err(GrammarError::Expected(Token::Dot)),
            [table, column] => Ok((table_ref(None, table), ColumnName::new(column))),
            [schema, table, column] => {
                Ok((table_ref(Some(schema.as_str()), table), ColumnName::new(column)))
            }
            [catalog, schema, table, column] if self.context.catalog.is_some() => {
                self.check_catalog(catalog)?;
                Ok((table_ref(Some(schema.as_str()), table), ColumnName::new(column)))
            }
            [] | [_, _, _, _, ..] => Err(GrammarError::CatalogQualifiedColumn),
        }
    }

    fn input(&mut self, first: &Param) -> Result<Input, GrammarError> {
        if matches!(first, Param::TableColumn { .. }) {
            let (table, column) = self.table_column()?;
            return Ok(Input { table, column: Some(column) });
        }
        Ok(Input { table: self.table()?, column: None })
    }

    fn check_catalog(&self, catalog: &str) -> Result<(), GrammarError> {
        if self.context.catalog == Some(catalog) { Ok(()) } else { Err(GrammarError::CrossCatalog) }
    }

    fn dotted_name(&mut self, max_parts: usize) -> Result<Vec<String>, GrammarError> {
        let mut parts = vec![self.ident()?];
        while parts.len() <= max_parts {
            let Some(rest) = self.rest.strip_prefix(Token::Dot.text()) else { break };
            self.rest = rest;
            parts.push(self.adjacent_ident()?);
        }
        Ok(parts)
    }

    fn option_key(&mut self) -> Option<&'a str> {
        self.skip_whitespace();
        let start = self.rest;
        let key = self.bare_word()?;
        if self.eat(Token::Equals) {
            return Some(key);
        }
        self.rest = start;
        None
    }

    fn ident(&mut self) -> Result<String, GrammarError> {
        self.skip_whitespace();
        self.adjacent_ident()
    }

    fn adjacent_ident(&mut self) -> Result<String, GrammarError> {
        if let Some(quoted) = self.rest.strip_prefix('"') {
            let text = self.quoted_text(quoted)?;
            return Ok(self.context.dialect.directive_ident(&text, true));
        }
        let word = self.bare_word().ok_or(GrammarError::ExpectedIdentifier)?;
        Ok(self.context.dialect.directive_ident(word, false))
    }

    fn quoted_text(&mut self, quoted: &'a str) -> Result<String, GrammarError> {
        let line = quoted.split_once('\n').map_or(quoted, |(before, _)| before);
        let close = closing_quote(line, '"').ok_or(GrammarError::UnterminatedQuotedIdentifier)?;
        let ident = quoted.get(..close).unwrap_or_default().replace("\"\"", "\"");
        if ident.is_empty() {
            return Err(GrammarError::EmptyQuotedIdentifier);
        }
        self.rest = quoted.get(close + 1..).unwrap_or_default();
        Ok(ident)
    }

    fn bare_word(&mut self) -> Option<&'a str> {
        let (word, rest) = split_bare_word(self.rest)?;
        self.rest = rest;
        Some(word)
    }

    fn eat(&mut self, token: Token) -> bool {
        self.skip_whitespace();
        let Some(rest) = self.rest.strip_prefix(token.text()) else { return false };
        self.rest = rest;
        true
    }

    fn token(&mut self, token: Token) -> Result<(), GrammarError> {
        if self.eat(token) { Ok(()) } else { Err(GrammarError::Expected(token)) }
    }

    fn skip_whitespace(&mut self) {
        self.rest = self.rest.trim_start_matches(DIRECTIVE_WHITESPACE);
    }
}

fn table_ref(schema: Option<&str>, table: &str) -> TableRef {
    TableRef { schema: schema.map(SchemaName::new), name: RelationName::new(table) }
}

#[cfg(test)]
mod tests {
    use sqlws_laws::{Input, OutputContract, Param, Params, SubjectFields, Value, names, params};

    use super::parse_args;
    use crate::directives::DirectiveContext;
    use crate::directives::test_support::{COUNTED, INTERVAL, KEYED, SUMMED, call, input, law};

    const SPREAD: Params = Params {
        positional: &[Param::Column("a"), Param::Columns("rest")],
        options: &[],
        subject: SubjectFields::TABLE,
    };

    const TABLED: Params = Params {
        positional: &[Param::Table { table: "input_table", schema: "input_schema" }],
        options: &[],
        subject: SubjectFields::TABLE,
    };

    #[test]
    fn parses_arguments_for_every_param_kind_across_lines_or_names_the_error() {
        let (table, column, columns) = (Value::table, Value::column, Value::columns);
        let (start, end) = (("start", column("a")), ("end", column("b")));
        let (orders, quoted) = (("input_table", table("orders")), ("input_table", table("Orders")));
        let billing = ("input_schema", Value::schema("billing"));
        let (n, filtered) = (("output_column", column("n")), ("filtered", Value::Flag(true)));
        let spread = call(&[&("a", column("x")), &("rest", columns(&["y", "z"]))]);
        let mapped = ("by", Value::pairs(&[("a", "x"), ("b", "b")]));
        let quoted_by = call(&[&start, &end, &("by", columns(&["Token", "interval"]))]);
        let catalog =
            "catalog-qualified table name is not supported; expected table or schema.table";
        let cases = [
            (&SPREAD, "(x, y, z)", Ok(spread)),
            (&SPREAD, "(x)", Err("`law` needs `rest`")),
            (&KEYED, "(by = (a -> x, b))", Ok(call(&[&mapped]))),
            (&KEYED, "()", Ok(call(&[]))),
            (&INTERVAL, "(a, b, by = (\"Token\", interval))", Ok(quoted_by)),
            (&INTERVAL, "(\n  \"a\n  b\", c\n)", Err("unterminated quoted identifier")),
            (&TABLED, "(orders)", Ok(call(&[&orders]))),
            (&TABLED, "(Billing.\"Orders\")", Ok(call(&[&quoted, &billing]))),
            (&TABLED, "(a.b.c)", Err(catalog)),
            (&COUNTED, "(orders ->)", Err("expected identifier")),
            (&COUNTED, "()", Err("`law` needs `input_table`")),
            (
                &COUNTED,
                "(\n    billing.orders\n    -> n,\n    filtered = true\n )",
                Ok(call(&[&orders, &billing, &n, &filtered])),
            ),
        ];
        for (params, text, expected) in cases {
            let parsed = parse_args(DirectiveContext::default(), &law(), params, text)
                .map_err(|error| error.to_string());
            assert_eq!(parsed, expected.map_err(str::to_owned), "{text:?}");
        }
    }

    #[test]
    fn reads_inputs_joined_by_a_plus_or_names_the_missing_part() {
        let more = |inputs: &[Input]| ("more_inputs", Value::Inputs(inputs.to_vec()));
        let (orders, n) =
            (("input_table", Value::table("orders")), ("output_column", Value::column("n")));
        let amount = ("input_column", Value::column("amount"));
        let web_total = more(&[input(None, "web", Some("total"))]);
        let quoted = more(&[
            input(Some("billing"), "Web Orders", Some("Net")),
            input(None, "orders", Some("tax")),
        ]);
        let tables = more(&[input(None, "web", None), input(Some("billing"), "orders", None)]);
        let identifier = Err("expected identifier");
        let cases = [
            (&SUMMED, "(orders.amount -> n)", Ok(call(&[&orders, &amount, &n]))),
            (
                &SUMMED,
                "(Orders.amount+WEB.total -> n)",
                Ok(call(&[&orders, &amount, &web_total, &n])),
            ),
            (
                &SUMMED,
                "(\n orders.amount\n + Billing.\"Web Orders\".\"Net\"\n + orders.tax\n -> n\n)",
                Ok(call(&[&orders, &amount, &quoted, &n])),
            ),
            (&COUNTED, "(orders + web + billing.orders)", Ok(call(&[&orders, &tables]))),
            (&COUNTED, "(orders + web + billing.orders -> n)", Ok(call(&[&orders, &tables, &n]))),
            (&SUMMED, "(orders.amount + -> n)", identifier.clone()),
            (&SUMMED, "(+ orders.amount -> n)", identifier.clone()),
            (&SUMMED, "(orders.amount + + web.total -> n)", identifier.clone()),
            (&COUNTED, "(orders +)", identifier),
            (&SUMMED, "(orders.amount + web -> n)", Err("expected `.`")),
            (&SUMMED, "(orders.amount, web.total -> n)", Err("expected `->`")),
            (&SUMMED, "(orders.amount web.total -> n)", Err("expected `->`")),
            (&SUMMED, "(orders.amount - web.total -> n)", Err("expected `->`")),
            (&SUMMED, "(orders.amount -> n + m)", Err("expected `)`")),
            (
                &SUMMED,
                "(orders.amount + a.b.c.d -> n)",
                Err("catalog-qualified table name is not supported; expected table.column or \
                     schema.table.column"),
            ),
        ];
        for (params, text, expected) in cases {
            let parsed = parse_args(DirectiveContext::default(), &law(), params, text)
                .map_err(|error| error.to_string());
            assert_eq!(parsed, expected.map_err(str::to_owned), "{text:?}");
        }
    }

    #[test]
    fn keyword_output_and_reference_parameters_compose_under_arbitrary_names() {
        let params = Params {
            positional: &[
                Param::Keyword { field: "direction", choices: &["forward", "reverse"] },
                Param::Output("shape"),
            ],
            options: &[Param::Reference("before"), Param::Reference("after")],
            subject: SubjectFields::TABLE,
        };
        let text = r#"(reverse, a integer, b text, before = "x.sql", after = "y.sql")"#;
        let parse = |text| parse_args(DirectiveContext::default(), &law(), &params, text);
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.get("direction"), Some(&Value::Keyword("reverse")));
        let Some(Value::Output(OutputContract::Typed(columns))) = parsed.get("shape") else {
            panic!("missing typed output");
        };
        assert_eq!(columns.len(), 2);
        assert_eq!(parsed.get("before"), Some(&Value::Reference("x.sql".to_owned())));
        assert_eq!(parsed.get("after"), Some(&Value::Reference("y.sql".to_owned())));
        let width = parse("(forward, columns = 2)").unwrap();
        assert_eq!(width.get("shape"), Some(&Value::Output(OutputContract::Width(2))));
        let error = parse("(other, a)").unwrap_err();
        assert_eq!(error.to_string(), "expected `forward` or `reverse`");
    }

    #[test]
    fn every_registry_option_is_a_named_kind() {
        for law in names() {
            for option in params(&law).unwrap().options {
                let nameable = matches!(
                    option,
                    Param::Column(_)
                        | Param::Columns(_)
                        | Param::Flag(_)
                        | Param::KeyMap(_)
                        | Param::Reference(_)
                        | Param::Keyword { .. }
                );
                let message = "directive options are matched by their single field name";
                assert!(nameable, "{message}: `{law}` has {option:?}");
            }
        }
    }
}
