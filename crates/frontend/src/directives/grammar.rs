use std::collections::BTreeMap;
use std::fmt;

use sqlws_ir::{ColumnName, LawName, RelationName, SchemaName};
use sqlws_laws::{Call, Param, Params, TableRef, Value};

use super::directive_laws;
use super::scan::closing_quote;
use super::split_bare_word;

const DIRECTIVE_WHITESPACE: [char; 3] = [' ', '\t', '\n'];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Token {
    Open,
    Close,
    Comma,
    Dot,
    Arrow,
    Equals,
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
        }
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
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
    #[error("expected `{0}`")]
    Expected(Token),
    #[error("invalid `{field}` value `{value}`; expected `true` or `false`")]
    InvalidFlag { field: &'static str, value: String },
    #[error("expected `true` or `false` for `{field}`")]
    MissingFlag { field: &'static str },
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
    #[error("unexpected trailing token `{0}`")]
    TrailingToken(String),
}

fn law_list() -> String {
    let names: Vec<String> = directive_laws().iter().map(|law| format!("`{law}`")).collect();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, [first])) => format!("{first} or {last}"),
        Some((last, init)) => format!("{}, or {last}", init.join(", ")),
    }
}

pub(crate) fn parse_args(law: &LawName, params: &Params, text: &str) -> Result<Call, GrammarError> {
    let mut reader = Reader {
        law,
        params,
        cursor: Cursor { rest: text },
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
        loop {
            self.argument()?;
            if self.cursor.eat(Token::Close) {
                return Ok(());
            }
            if !self.cursor.eat(Token::Comma) {
                return Err(GrammarError::Expected(Token::Close));
            }
        }
    }

    fn argument(&mut self) -> Result<(), GrammarError> {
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
        let named = self.params.options.iter().find_map(|param| {
            option_name(param).filter(|name| *name == key).map(|name| (name, param))
        });
        let Some((field, param)) = named else {
            return Err(GrammarError::UnknownOption { law: self.law.clone(), key: key.to_owned() });
        };
        if self.values.contains_key(field) {
            return Err(GrammarError::RepeatedOption { field });
        }
        self.value(param)
    }

    fn value(&mut self, param: &Param) -> Result<(), GrammarError> {
        match *param {
            Param::Column(field) => {
                self.values.insert(field, Value::Column(self.cursor.column()?));
            }
            Param::Columns(field) => {
                self.values.insert(field, Value::Columns(self.cursor.column_list()?));
            }
            Param::Flag(field) => {
                self.values.insert(field, Value::Flag(self.cursor.flag(field)?));
            }
            Param::KeyMap(field) => {
                self.values.insert(field, Value::Pairs(self.cursor.key_map()?));
            }
            Param::Table { table, schema } => {
                let reference = self.cursor.table()?;
                self.put_table(table, schema, reference);
            }
            Param::TableColumn { table, schema, column } => {
                let (reference, name) = self.cursor.table_column()?;
                self.put_table(table, schema, reference);
                self.put(column, Value::Column(name));
            }
            Param::Arrow(from, to) => {
                self.value(from)?;
                self.cursor.token(Token::Arrow)?;
                self.value(to)?;
            }
            Param::OptionalArrow(from, to) => {
                self.value(from)?;
                if self.cursor.eat(Token::Arrow) {
                    self.value(to)?;
                }
            }
        }
        Ok(())
    }

    fn put(&mut self, field: &'static str, value: Value) {
        self.values.insert(field, value);
    }

    fn put_table(&mut self, table: &'static str, schema: &'static str, reference: TableRef) {
        self.put(table, Value::Table(reference.name));
        if let Some(name) = reference.schema {
            self.put(schema, Value::Schema(name));
        }
    }

    fn finish(mut self) -> Result<Call, GrammarError> {
        if let Some((field, columns)) = self.remaining_columns.take() {
            self.put(field, Value::Columns(columns));
        }
        if let Some(missing) = self.params.positional.get(self.filled) {
            return Err(GrammarError::MissingArgument {
                law: self.law.clone(),
                field: first_field(missing),
            });
        }
        self.cursor.skip_whitespace();
        if !self.cursor.rest.is_empty() {
            return Err(GrammarError::TrailingToken(self.cursor.rest.to_owned()));
        }
        let call = Call::new(self.law.clone());
        Ok(self.values.into_iter().fold(call, |call, (field, value)| call.with(field, value)))
    }
}

const fn option_name(param: &Param) -> Option<&'static str> {
    match *param {
        Param::Column(name) | Param::Columns(name) | Param::Flag(name) | Param::KeyMap(name) => {
            Some(name)
        }
        Param::Table { .. }
        | Param::TableColumn { .. }
        | Param::Arrow(..)
        | Param::OptionalArrow(..) => None,
    }
}

const fn first_field(param: &Param) -> &'static str {
    match *param {
        Param::Table { table, .. } | Param::TableColumn { table, .. } => table,
        Param::Column(name) | Param::Columns(name) | Param::Flag(name) | Param::KeyMap(name) => {
            name
        }
        Param::Arrow(from, _) | Param::OptionalArrow(from, _) => first_field(from),
    }
}

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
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
            [] | [_, _, _, _, ..] => Err(GrammarError::CatalogQualifiedColumn),
        }
    }

    fn dotted_name(&mut self, max_parts: usize) -> Result<Vec<String>, GrammarError> {
        let mut parts = vec![self.ident()?];
        while parts.len() <= max_parts {
            let Some(rest) = self.rest.strip_prefix(Token::Dot.text()) else {
                break;
            };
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
            return self.quoted_ident(quoted);
        }
        // SQL unquoted identifiers fold ASCII letters to lowercase.
        self.bare_word().map(str::to_ascii_lowercase).ok_or(GrammarError::ExpectedIdentifier)
    }

    fn quoted_ident(&mut self, quoted: &'a str) -> Result<String, GrammarError> {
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
    use sqlws_ir::{ColumnName, LawName};
    use sqlws_laws::{Call, Param, Params, SubjectFields, Value, names, params};

    use super::{GrammarError, Token, parse_args};

    const SPREAD: Params = Params {
        positional: &[Param::Column("a"), Param::Columns("rest")],
        options: &[],
        subject: SubjectFields::TABLE,
    };

    const KEYED: Params =
        Params { positional: &[], options: &[Param::KeyMap("by")], subject: SubjectFields::TABLE };

    const INTERVAL: Params = Params {
        positional: &[Param::Column("start"), Param::Column("end")],
        options: &[Param::Columns("by")],
        subject: SubjectFields::TABLE,
    };

    const TABLED: Params = Params {
        positional: &[Param::Table { table: "t", schema: "s" }],
        options: &[],
        subject: SubjectFields::TABLE,
    };

    const COUNTED: Params = Params {
        positional: &[Param::OptionalArrow(
            &Param::Table { table: "t", schema: "s" },
            &Param::Column("c"),
        )],
        options: &[Param::Flag("filtered")],
        subject: SubjectFields::OUTPUT,
    };

    fn law() -> LawName {
        LawName::new("law")
    }

    fn pairs(names: &[(&str, &str)]) -> Value {
        Value::Pairs(names.iter().map(|&(a, b)| (ColumnName::new(a), ColumnName::new(b))).collect())
    }

    #[test]
    fn columns_takes_the_remaining_positionals() {
        let call = parse_args(&law(), &SPREAD, "(x, y, z)").unwrap();
        let expected = Call::new(law())
            .with("a", Value::column("x"))
            .with("rest", Value::columns(&["y", "z"]));
        assert_eq!(call, expected);

        let err = parse_args(&law(), &SPREAD, "(x)").unwrap_err();
        assert_eq!(err, GrammarError::MissingArgument { law: law(), field: "rest" });
        assert_eq!(err.to_string(), "`law` needs `rest`");
    }

    #[test]
    fn key_map_option_reads_pairs() {
        let mapped = parse_args(&law(), &KEYED, "(by = (a -> x, b))").unwrap();
        assert_eq!(mapped, Call::new(law()).with("by", pairs(&[("a", "x"), ("b", "b")])));

        let single = parse_args(&law(), &KEYED, "(by = a)").unwrap();
        assert_eq!(single, Call::new(law()).with("by", pairs(&[("a", "a")])));

        let absent = parse_args(&law(), &KEYED, "()").unwrap();
        assert_eq!(absent, Call::new(law()));
    }

    #[test]
    fn columns_option_reads_one_or_many() {
        let bounds =
            Call::new(law()).with("start", Value::column("a")).with("end", Value::column("b"));

        let absent = parse_args(&law(), &INTERVAL, "(a, b)").unwrap();
        assert_eq!(absent, bounds);

        let one = parse_args(&law(), &INTERVAL, "(a, b, by = token)").unwrap();
        assert_eq!(one, bounds.clone().with("by", Value::columns(&["token"])));

        let many = parse_args(&law(), &INTERVAL, "(a, b, by = (\"Token\", interval))").unwrap();
        assert_eq!(many, bounds.with("by", Value::columns(&["Token", "interval"])));

        let err = parse_args(&law(), &INTERVAL, "(a, b, by = ())").unwrap_err();
        assert_eq!(err, GrammarError::ExpectedIdentifier);

        let err = parse_args(&law(), &INTERVAL, "(a, b, by = (x -> y))").unwrap_err();
        assert_eq!(err, GrammarError::Expected(Token::Close));
    }

    #[test]
    fn table_reads_one_or_two_parts() {
        let bare = parse_args(&law(), &TABLED, "(orders)").unwrap();
        assert_eq!(bare, Call::new(law()).with("t", Value::table("orders")));

        let qualified = parse_args(&law(), &TABLED, "(Billing.\"Orders\")").unwrap();
        let expected =
            Call::new(law()).with("t", Value::table("Orders")).with("s", Value::schema("billing"));
        assert_eq!(qualified, expected);

        let err = parse_args(&law(), &TABLED, "(a.b.c)").unwrap_err();
        assert_eq!(err, GrammarError::CatalogQualifiedTable);
        assert_eq!(
            err.to_string(),
            "catalog-qualified table name is not supported; expected table or schema.table"
        );
    }

    #[test]
    fn optional_arrow_reads_with_and_without_a_target() {
        let bare = parse_args(&law(), &COUNTED, "(orders)").unwrap();
        assert_eq!(bare, Call::new(law()).with("t", Value::table("orders")));

        let target = parse_args(&law(), &COUNTED, "(billing.orders -> n)").unwrap();
        let expected = Call::new(law())
            .with("t", Value::table("orders"))
            .with("s", Value::schema("billing"))
            .with("c", Value::column("n"));
        assert_eq!(target, expected);

        let err = parse_args(&law(), &COUNTED, "(orders ->)").unwrap_err();
        assert_eq!(err, GrammarError::ExpectedIdentifier);
        assert_eq!(err.to_string(), "expected identifier");

        let filtered = parse_args(&law(), &COUNTED, "(orders -> n, filtered = true)").unwrap();
        let expected = Call::new(law())
            .with("t", Value::table("orders"))
            .with("c", Value::column("n"))
            .with("filtered", Value::Flag(true));
        assert_eq!(filtered, expected);

        let err = parse_args(&law(), &COUNTED, "()").unwrap_err();
        assert_eq!(err, GrammarError::MissingArgument { law: law(), field: "t" });
    }

    #[test]
    fn parses_arguments_with_newlines_and_rejects_multiline_quotes() {
        let call = parse_args(
            &law(),
            &COUNTED,
            "(\n    billing.orders\n    -> n,\n    filtered = true\n )",
        )
        .unwrap();
        let expected = Call::new(law())
            .with("t", Value::table("orders"))
            .with("s", Value::schema("billing"))
            .with("c", Value::column("n"))
            .with("filtered", Value::Flag(true));
        assert_eq!(call, expected);

        let mapped = parse_args(&law(), &KEYED, "(\n  by = (\n    a -> x,\n    b\n  )\n)").unwrap();
        assert_eq!(mapped, Call::new(law()).with("by", pairs(&[("a", "x"), ("b", "b")])));

        let err = parse_args(&law(), &INTERVAL, "(\n  \"a\n  b\", c\n)").unwrap_err();
        assert_eq!(err, GrammarError::UnterminatedQuotedIdentifier);
    }

    #[test]
    fn every_registry_option_is_a_named_kind() {
        for law in names() {
            for option in params(&law).unwrap().options {
                assert!(
                    matches!(
                        option,
                        Param::Column(_) | Param::Columns(_) | Param::Flag(_) | Param::KeyMap(_)
                    ),
                    "`{law}` has an option that a directive cannot name: {option:?}"
                );
            }
        }
    }
}
