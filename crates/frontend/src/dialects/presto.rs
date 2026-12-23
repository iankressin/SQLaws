//! `PrestoDB` 0.300 with exact decimal literals and one catalog per schema.

use sqlparser::ast::{DataType, Expr};
use sqlparser::dialect::Dialect as ParserDialect;
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::{Token, TokenWithSpan};

use super::shared::{Definition, numeric_typmod, reserved_word, valid_decimal};
use super::{IntegerInputs, NumericInputs, ValueRequirements, unsupported_at};
use crate::FrontendError;
use crate::lower::is_bare_comparison;
use crate::span::{TextSpan, from_sqlparser_span};

pub(super) static DEFINITION: Definition = Definition {
    reserved: RESERVED,
    max_scale_increase: Some(MAX_PRECISION - 1),
    repair_tokens: validate_tokens,
    cast_type: supported_target,
    ..Definition::standard(
        &PrestoParser,
        ValueRequirements {
            integers: IntegerInputs::Bounded { min: i64::MIN, max: i64::MAX },
            numeric: NumericInputs::FiniteDecimal { max_precision: MAX_PRECISION },
        },
        SUPPORT,
    )
};

const MAX_PRECISION: u16 = 38;

fn supported_target(ty: &DataType) -> bool {
    if let DataType::Decimal(info) = ty {
        return numeric_typmod(info)
            .is_ok_and(|modifier| modifier.is_none_or(|m| valid_decimal(m, MAX_PRECISION)));
    }
    matches!(ty, DataType::BigInt(None) | DataType::Boolean | DataType::Varchar(None))
}

#[derive(Debug)]
struct PrestoParser;

impl ParserDialect for PrestoParser {
    fn is_identifier_start(&self, ch: char) -> bool {
        ch == '_' || ch.is_ascii_alphabetic()
    }

    fn is_identifier_part(&self, ch: char) -> bool {
        self.is_identifier_start(ch) || ch.is_ascii_digit()
    }

    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        ch == '"'
    }

    fn parse_infix(
        &self,
        parser: &mut Parser<'_>,
        expr: &Expr,
        _precedence: u8,
    ) -> Option<Result<Expr, ParserError>> {
        let [op, next] = parser.peek_tokens_ref();
        let operator = keyword(&op.token);
        if matches!(operator, Keyword::AND | Keyword::OR) {
            return None;
        }
        if is_bare_comparison(expr)
            || matches!(
                expr,
                Expr::Between { .. } | Expr::In { .. } | Expr::IsNull(_) | Expr::IsNotNull(_)
            )
        {
            return Some(parser.expected_ref("AND, OR or the end of a predicate", op));
        }
        if operator != Keyword::IS && keyword(&next.token) == Keyword::NOT {
            return Some(parser.expected_ref("a value or a parenthesized predicate", next));
        }
        None
    }

    fn supports_string_literal_column_alias(&self, _explicit: bool) -> bool {
        false
    }

    fn supports_string_literal_table_alias(&self, _explicit: bool) -> bool {
        false
    }

    fn supports_string_literal_concatenation(&self) -> bool {
        false
    }

    fn supports_string_literal_concatenation_with_newline(&self) -> bool {
        false
    }
}

const RESERVED: &str = "alter and as between by case cast constraint create cross cube \
    current_date current_time current_timestamp current_user deallocate delete describe \
    distinct drop else end escape except exists extract false for from full group grouping \
    having in inner insert intersect into is join left like localtime localtimestamp \
    natural normalize not null on or order outer prepare recursive right rollup select \
    table then true uescape union unnest using values when where with";

fn validate_tokens(
    sql: &str,
    tokens: Vec<TokenWithSpan>,
) -> Result<Vec<TokenWithSpan>, FrontendError> {
    if let Some((offset, _)) =
        sql.match_indices('\r').find(|(i, _)| sql.as_bytes().get(i + 1) != Some(&b'\n'))
    {
        return Err(unsupported_at("bare carriage return", Some(TextSpan { offset, len: 1 })));
    }
    let mut previous: Option<&TokenWithSpan> = None;
    let mut earlier_keyword = Keyword::NoKeyword;
    for token in tokens.iter().filter(|t| !matches!(t.token, Token::Whitespace(_))) {
        let prior = previous.map(|t| &t.token);
        let prior_keyword = prior.map_or(Keyword::NoKeyword, keyword);
        let expects_name = prior == Some(&Token::Period)
            || matches!(prior_keyword, Keyword::FROM | Keyword::JOIN | Keyword::WITH);
        let reject = |why| unsupported_at(why, from_sqlparser_span(sql, token.span));
        if token.token == Token::SemiColon && matches!(prior, None | Some(Token::SemiColon)) {
            return Err(reject("empty statement"));
        }
        if expects_name && matches!(token.token, Token::SingleQuotedString(_)) {
            return Err(reject("single-quoted relation name"));
        }
        if matches!(token.token, Token::DoubleEq | Token::Colon | Token::AtSign) {
            return Err(reject("invalid Presto operator or placeholder"));
        }
        if let Token::Number(raw, _) = &token.token {
            validate_number(raw).map_err(reject)?;
        }
        if let Token::Word(word) = &token.token
            && word.quote_style.is_none()
        {
            if matches!(prior, Some(Token::Number(..)))
                && previous.is_some_and(|p| p.span.end == token.span.start)
            {
                return Err(reject("trailing characters after a number"));
            }
            if word.value.eq_ignore_ascii_case("isnull")
                || word.value.eq_ignore_ascii_case("notnull")
            {
                return Err(reject("postfix ISNULL or NOTNULL"));
            }
            if word.keyword == Keyword::NULL
                && prior_keyword == Keyword::NOT
                && earlier_keyword != Keyword::IS
            {
                return Err(reject("NOT NULL outside IS NOT NULL"));
            }
            if (expects_name || prior_keyword == Keyword::AS)
                && reserved_word(RESERVED, &word.value)
            {
                return Err(reject("unquoted reserved identifier"));
            }
        }
        earlier_keyword = prior_keyword;
        previous = Some(token);
    }
    Ok(tokens)
}

fn validate_number(raw: &str) -> Result<(), &'static str> {
    if raw.contains(['e', 'E', '_']) {
        return Err("exponent or digit separator in exact number");
    }
    if !raw.contains('.') && raw.parse::<i64>().is_err() {
        return Err("integer literal outside BIGINT range");
    }
    Ok(())
}

fn keyword(token: &Token) -> Keyword {
    if let Token::Word(word) = token { word.keyword } else { Keyword::NoKeyword }
}

const SUPPORT: &str = r#"| **[PrestoDB 0.300](#prestodb)** · `[session]` `dialect = "presto"` with `catalog` and `schema` | Other catalogs, PostgreSQL session settings, unmodeled casts and coercions |
| Single `SELECT`, ordinary CTEs, projections, `DISTINCT`, `WHERE`, inner and left joins with `ON`, `GROUP BY`, `COUNT`, `MIN`, `MAX`, `ORDER BY` with optional integer `LIMIT`. NULLs sort last by default in both directions. | Unordered limits, parameterized limits, `OFFSET`, `USING`, materialized CTEs, column alias lists, subqueries in `FROM` or predicates, `HAVING`, `SUM`, `AVG`, `CASE`, `NULLIF`, `COALESCE` with more than two arguments, arithmetic and division checks |
| Case-insensitive names, double quotes, one to three table name parts, `?` application parameters, booleans, BIGINT, text equality, finite DECIMAL up to precision 38, exact casts and three-valued predicates | `$1`, `::`, temporal and range types, patterns, exponent notation, decimal rounding, nonfinite values and symbolic decimals without a fixed precision and scale |
"#;

#[cfg(test)]
mod tests {
    use sqlparser::tokenizer::{Token, Tokenizer};

    use crate::Dialect;
    use crate::span::from_sqlparser_span;

    fn dialect() -> Dialect {
        Dialect::registered().iter().copied().find(|d| d.name() == "presto").unwrap()
    }

    #[test]
    fn only_markers_outside_quotes_and_comments_get_positions() {
        let sql = r#"SELECT '?', "?", ? /* no ? */ FROM t WHERE "é" = ? -- ?"#;
        let dialect = dialect();
        let tokens = Tokenizer::new(dialect.parser(), sql).tokenize_with_location().unwrap();
        let markers: Vec<_> = dialect
            .tokens(sql, tokens)
            .unwrap()
            .into_iter()
            .filter_map(|token| {
                let Token::Placeholder(label) = token.token else { return None };
                let span = from_sqlparser_span(sql, token.span).unwrap();
                assert_eq!(sql.get(span.offset..span.offset + span.len), Some("?"));
                Some((label, span.offset))
            })
            .collect();
        assert_eq!(
            markers,
            [
                ("$1".to_owned(), sql.find("? /*").unwrap()),
                ("$2".to_owned(), sql.find("? --").unwrap())
            ]
        );
    }

    #[test]
    fn predicates_require_parentheses_before_another_comparison() {
        for predicate in [
            "price IS NULL = TRUE",
            "price IS NOT NULL IS NULL",
            "price BETWEEN 1 AND 9 IS NULL",
            "price NOT IN (1,2) = FALSE",
            "active = NOT active",
            "id = id IS NULL",
        ] {
            let sql = format!("SELECT id FROM offers WHERE {predicate}");
            let error = dialect().check_sql_syntax(&sql).expect_err(&sql);
            assert!(crate::diagnostic_span(&sql, &error).is_some(), "{sql}: {error}");
        }
        for predicate in [
            "(price IS NULL) = TRUE",
            "(price BETWEEN 1 AND 9) IS NULL",
            "price IS NOT NULL AND NOT active",
            "active = (NOT active)",
            "price NOT IN (1,2) OR active",
        ] {
            let sql = format!("SELECT id FROM offers WHERE {predicate}");
            dialect().check_sql_syntax(&sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
        }
    }

    #[test]
    fn reserved_words_need_quotes_and_numeric_tokens_have_a_signed_limit() {
        for sql in [
            r#"SELECT o."order" AS "table" FROM "select" o"#,
            r#"SELECT id AS "table" FROM offers AS "where"; -- ok"#,
            "SELECT id FROM offers WHERE label = 'literal';",
            "SELECT 9223372036854775807 AS n FROM t",
            "SELECT id FROM t WHERE id IS NOT NULL",
        ] {
            dialect().check_sql_syntax(sql).unwrap_or_else(|err| panic!("{sql}: {err}"));
        }
        for sql in [
            "SELECT o.order FROM orders o",
            "SELECT id AS table FROM orders",
            "SELECT id AS 'label' FROM orders",
            "SELECT id 'label' FROM orders",
            "SELECT id FROM orders 't'",
            "SELECT id FROM 'orders'",
            "SELECT id FROM orders; ;",
            "; SELECT id FROM orders",
            "SELECT 9223372036854775808 AS n FROM t",
            "SELECT -9223372036854775808 AS n FROM t",
            "SELECT id FROM t WHERE id = $1",
        ] {
            dialect().check_sql_syntax(sql).expect_err(sql);
        }
    }
}
