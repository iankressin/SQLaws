use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::keywords::Keyword;
use sqlparser::tokenizer::{Token, TokenWithSpan};

use super::shared::{Definition, Extension, Identifiers, Namespace, Placeholders};
use super::{IntegerInputs, NumericInputs, ValueRequirements, unsupported_at};
use crate::FrontendError;
use crate::span::from_sqlparser_span;

pub(super) static DEFINITION: Definition = Definition {
    namespace: Namespace::SearchPath,
    identifiers: Identifiers::PreserveQuoted { max_bytes: 63 },
    reserved: WORDS,
    hidden_columns: &["ctid", "tableoid", "xmin", "xmax", "cmin", "cmax"],
    placeholders: Placeholders::Numbered,
    repair_tokens,
    descending_nulls: sqlws_ir::NullPlacement::First,
    extensions: &[
        Extension::ExtendedStrings,
        Extension::ZeroOffset,
        Extension::ParameterLimit,
        Extension::JoinUsing,
        Extension::JoinForms,
        Extension::MaterializedCte,
        Extension::DerivedTables,
        Extension::ColumnAliasLists,
        Extension::Subqueries,
        Extension::SetOperations,
        Extension::SelectWithoutFrom,
        Extension::Having,
        Extension::Arithmetic,
        Extension::DivisionChecks,
        Extension::Temporal,
        Extension::Intervals,
        Extension::Ranges,
        Extension::Patterns,
        Extension::Opaque,
        Extension::UntypedStrings,
        Extension::UnknownAsText,
        Extension::IndependentListComparisons,
        Extension::WideIntegerLiterals,
        Extension::NumericWidening,
        Extension::ExtendedCasts,
        Extension::ImplicitLabels,
        Extension::ReservedColumnAliases,
        Extension::DescribeCasts,
        Extension::EraseExtremaModifier,
        Extension::PerGroupLimit,
        Extension::RowExpressions,
        Extension::ConditionalValues,
    ],
    aggregate: |_| true,
    numeric: crate::numeric::parse_numeric,
    cast_type: |_| true,
    ..Definition::standard(
        &PostgreSqlDialect {},
        ValueRequirements {
            integers: IntegerInputs::Unbounded,
            numeric: NumericInputs::Unrestricted,
        },
        SUPPORT,
    )
};

const WORDS: &str = "all analyse analyze and any array as asc asymmetric authorization binary both \
        case cast check collate collation column concurrently constraint create cross current_catalog \
        current_date current_role current_schema current_time current_timestamp current_user default \
        deferrable desc distinct do else end except false fetch for foreign freeze from full grant \
        group having ilike in initially inner intersect into is isnull join lateral leading left like \
        limit localtime localtimestamp natural not notnull null offset on only or order outer overlaps \
        placing primary references returning right select session_user similar some symmetric system_user \
        table tablesample then to trailing true union unique user using variadic verbose when where window with";

fn repair_tokens(
    sql: &str,
    tokens: Vec<TokenWithSpan>,
) -> Result<Vec<TokenWithSpan>, FrontendError> {
    let mut output = Vec::with_capacity(tokens.len());
    let mut tokens = tokens.into_iter();
    let mut follows_value = false;
    let mut after_dot = false;
    while let Some(mut token) = tokens.next() {
        if matches!(token.token, Token::Whitespace(_)) {
            output.push(token);
            continue;
        }
        if matches!(token.token, Token::Number(..))
            && let Some(next) = tokens.as_slice().first()
            && matches!(&next.token, Token::Word(word) if word.quote_style.is_none())
            && token.span.end == next.span.start
        {
            let span = from_sqlparser_span(sql, token.span.union(&next.span));
            return Err(unsupported_at("trailing junk after numeric literal", span));
        }
        if token.token == Token::DoubleEq {
            let span = from_sqlparser_span(sql, token.span);
            return Err(unsupported_at("binary operator `==`", span));
        }
        if let Token::Word(word) = &token.token
            && word.quote_style == Some('"')
            && word.value.is_empty()
        {
            let span = from_sqlparser_span(sql, token.span);
            return Err(unsupported_at("zero-length delimited identifier", span));
        }
        // PostgreSQL: INTERVAL can name a column unless it introduces a string literal
        // (with optional precision) or names a cast target. The parser loses the precision,
        // which rounds the literal.
        if let Token::Word(word) = &mut token.token
            && word.keyword == Keyword::INTERVAL
            && word.quote_style.is_none()
            && !after_dot
        {
            if !interval_literal_or_type(&output, tokens.as_slice()) {
                word.keyword = Keyword::NoKeyword;
            } else if !names_cast_target(&output) && precision_follows(tokens.as_slice()) {
                let span = from_sqlparser_span(sql, token.span);
                return Err(unsupported_at("INTERVAL with a precision", span));
            }
        }
        // PostgreSQL: reads postfix ISNULL as IS NULL, even where an implicit alias could appear.
        if follows_value
            && let Token::Word(word) = &token.token
            && word.quote_style.is_none()
            && word.value.eq_ignore_ascii_case("isnull")
        {
            output.push(TokenWithSpan::new(Token::make_keyword("IS"), token.span));
            token.token = Token::make_keyword("NULL");
        }
        // PostgreSQL: accepts postfix NOTNULL and IS NOT NULL, but NOT NULL by itself
        // must start an expression. The parser otherwise folds all three spellings.
        if follows_value
            && matches!(&token.token, Token::Word(word) if word.keyword == Keyword::NOT)
            && next_is_null(tokens.as_slice())
        {
            let span = from_sqlparser_span(sql, token.span);
            return Err(unsupported_at("postfix NOT NULL (use IS NOT NULL)", span));
        }
        follows_value = after_dot || ends_value(&token.token);
        after_dot = token.token == Token::Period;
        output.push(token);
    }
    Ok(output)
}

fn significant_tokens(tokens: &[TokenWithSpan]) -> impl DoubleEndedIterator<Item = &Token> {
    tokens.iter().map(|t| &t.token).filter(|token| !matches!(token, Token::Whitespace(_)))
}

fn interval_literal_or_type(before: &[TokenWithSpan], after: &[TokenWithSpan]) -> bool {
    names_cast_target(before)
        || matches!(
            significant_tokens(after).next(),
            Some(
                Token::LParen
                    | Token::SingleQuotedString(_)
                    | Token::EscapedStringLiteral(_)
                    | Token::DollarQuotedString(_)
                    | Token::UnicodeStringLiteral(_)
                    | Token::NationalStringLiteral(_)
            )
        )
}

fn names_cast_target(before: &[TokenWithSpan]) -> bool {
    let previous = significant_tokens(before).next_back();
    matches!(previous, Some(Token::DoubleColon))
        || matches!(previous, Some(Token::Word(word)) if word.keyword == Keyword::AS)
}

fn precision_follows(after: &[TokenWithSpan]) -> bool {
    let mut after = significant_tokens(after);
    after.next() == Some(&Token::LParen) && matches!(after.next(), Some(Token::Number(..)))
}

fn next_is_null(tokens: &[TokenWithSpan]) -> bool {
    matches!(
        significant_tokens(tokens).next(),
        Some(Token::Word(word)) if word.keyword == Keyword::NULL
    )
}

fn ends_value(token: &Token) -> bool {
    matches!(token, Token::RParen | Token::Number(..) | Token::SingleQuotedString(_))
        || matches!(token, Token::Word(word) if !matches!(word.keyword,
            Keyword::IS | Keyword::SELECT | Keyword::DISTINCT | Keyword::ALL | Keyword::WHERE
            | Keyword::ON | Keyword::NOT | Keyword::AND | Keyword::OR | Keyword::BETWEEN
            | Keyword::BY | Keyword::HAVING | Keyword::WHEN | Keyword::THEN | Keyword::ELSE
            | Keyword::AS))
}

const SUPPORT: &str = "\
| **PostgreSQL** (default) · `[session]` `dialect = \"postgres\"` | Other dialects require explicit selection. |\n\
| Single `SELECT` statement with or [without `FROM`](#subquery-predicates), including 2-part `schema.table`, 3-part `schema.table.column`, and `schema.table.*` | `VALUES`, non-`SELECT`, 3-part catalog-qualified table names (`database.schema.table`, `database.schema.table.col`, `database.schema.table.*`), qualified functions/types (`pg_catalog.sum`), `$user` in `[session].search_path` |
| `WITH` CTEs, including chained, nested, and self-joined CTEs; unqualified `FROM t` matches a visible CTE before `[session].search_path`, while schema-qualified `FROM s.t` bypasses CTEs and `search_path` to read the base table; `[NOT] MATERIALIZED` is accepted except when a `NOT MATERIALIZED` CTE depends on a limit, `DISTINCT ON` or `row_number()` | `WITH RECURSIVE`, a CTE name declared twice in one `WITH` |
| `UNION ALL`, `UNION`, `INTERSECT` and `EXCEPT` at the top level, in CTEs and in `FROM` and scalar subqueries. The first branch names the columns, `int` widens to `numeric`, and a trailing `ORDER BY` or `LIMIT` applies to the whole result and sorts by output names or positions. Paired opaque columns must share one PostgreSQL type. | `INTERSECT ALL`, `EXCEPT ALL`, parenthesized operands, other type mixes (write `NULL::type` for a bare `NULL`), `ORDER BY` expressions, set operations inside `EXISTS` or `IN` |\n\
| `INNER`, `LEFT [OUTER]`, `RIGHT [OUTER]` and `FULL [OUTER]` joins with `ON`, `USING (...)`, or `USING (...) AS alias` (including chained joins, self-joins with aliases, and cross-schema joins on shared bare table names such as `billing.orders JOIN public.orders`, where unqualified `orders.col` is rejected as ambiguous); their `NATURAL` forms; `CROSS JOIN` and comma-separated `FROM` items | `FULL` joins on a non-constant condition without an equality between the two sides |
| `FROM (SELECT ...) t` and `JOIN (SELECT ...) t`, with an optional alias. Column lists such as `t (id, n)` rename the first columns of a table, `FROM` subquery or CTE in order. A list may be shorter than the relation. | `LATERAL`, references to other `FROM` items inside a `FROM` subquery, lists longer than the relation |
| `WHERE`, `SELECT [DISTINCT]`, `*` / `t.*` / `s.t.*`, expressions with `AS alias`, `OFFSET 0` or an offset parameter fixed at zero | Other offsets, `FETCH`, `WINDOW`, `QUALIFY` |
| `ORDER BY` on columns, aliases, output positions and supported aggregates, with `ASC`/`DESC` and `NULLS FIRST`/`LAST`. Laws check the rows and their multiplicities, independent of display order. | Opaque sort keys, custom ordering operators, hidden sort keys with `SELECT DISTINCT` |
| `ORDER BY ... LIMIT n` with an integer literal from 0 through 9223372036854775807 and integer, numeric, boolean, date, timestamp (including `timestamptz`) or [collated text](#text-ordering) keys | Unordered limits, text keys without a known collation, opaque keys with limits, `NOT MATERIALIZED` CTEs that depend on `LIMIT` |
| `SELECT DISTINCT ON (keys) ... ORDER BY keys, ...` with columns, aliases, output positions or supported aggregates as keys. `row_number() OVER (PARTITION BY columns ORDER BY columns) AS rn` in a CTE or a `FROM` subquery, read by a `SELECT` with one top-level `rn = 1`, `rn <= n` or `rn < n` filter. Both keep the first rows of each group, and NULL keys form one group. | `DISTINCT ON` without `ORDER BY`, returning `rn` or using it anywhere else, joining the numbered query before the filter, a column list on the numbered query, reading it in `EXISTS`, `IN` or a correlated subquery, `rank()`, `SUM(...) OVER` and all other window functions, window frames, named windows |
| `GROUP BY` on columns and supported expressions, `COUNT(*)`, `COUNT(x)`, `COUNT(ALL x)`, `COUNT(DISTINCT x)` on non-opaque values, `SUM(x)` on `int` or `numeric`, `AVG([ALL] x)` on `int` or `numeric(p,s)`, `MIN(x)` and `MAX(x)` on ordered numeric, temporal or [text](#text-ordering) values, each with an optional `FILTER (WHERE ...)`. The argument `x` can be a column or a supported expression such as `a + b` or `COALESCE(a, 0)`. `HAVING` over grouping columns, grouping expressions and these aggregates, with or without `GROUP BY`. | `GROUP BY` positions, output aliases and constants, output aliases and subqueries in `HAVING`, distinct counts on opaque columns, `SUM(DISTINCT x)`, `AVG(DISTINCT x)`, `AVG` over a `numeric` expression without a fixed scale such as `amount + 0.5`, nested aggregates, `MIN` and `MAX` on booleans, opaque types or text without a known collation, other non-aggregate functions, qualified function names (`pg_catalog.sum`) |
| `=`, `!=`/`<>`, `+`, `-`, unary `-`, `AND`, `OR`, `NOT`, `IS [NOT] NULL`; `<`, `<=`, `>`, `>=` on `int`, `numeric`, `date`, `timestamp`, `timestamptz` and [collated text](#text-ordering). `*` on `int` and `numeric`. Searched and simple `CASE`, `NULLIF`, and `COALESCE` with two or more arguments, when the values have compatible types. The values can be aggregates | Division in value expressions, `%`, `CASE`, `NULLIF` and `COALESCE` that return `opaque` values, `real`/`double precision` values, ordering comparisons on `bool`, `opaque` or text without a known collation, string literals compared with `opaque` columns |
| Zero-divisor checks on divisions that are a SELECT item or a `CASE` result in one, with optional `NULLIF` guards | Quotient values, divisions in conditions or other nested expressions, and division with `WITH`, `FROM` subqueries, `DISTINCT`, `ORDER BY` or `LIMIT` |
| `[NOT] LIKE` and `[NOT] ILIKE` with [literal patterns](#text-patterns) and the builtin C.UTF-8 setting | Non-ASCII ILIKE patterns, pattern expressions, explicit `ESCAPE`, `ANY` |
| `x [NOT] BETWEEN a AND b`, `x [NOT] IN (a, b, ...)` for scalar columns and literals with supported coercions | Row-valued lists and opaque operands in `IN` |
| `[NOT] EXISTS (SELECT ...)` and `col [NOT] IN (SELECT [DISTINCT] col ...)` as top-level `WHERE` conditions joined by `AND`. Inner filters and selected columns may refer to the outer query. | Subqueries under `OR`, correlations in an inner `ON`, nested predicates, aggregates, grouping, `HAVING`, ordering and limits inside these subqueries |
| [Scalar subqueries](#subquery-predicates) in `SELECT` items and top-level `WHERE` conditions, including `OR`, `NOT`, `+`, `-`, `*`, comparisons and `COALESCE`. A subquery that selects one aggregate expression without `GROUP BY` may read outer columns in `inner column = outer column` conditions of its `WHERE`. | Scalar subqueries in `ON`, `ORDER BY`, `GROUP BY`, `IN` operands, aggregate arguments and `FILTER` conditions, casts, `CASE` and `NULLIF`, and inside `EXISTS` or `IN` subqueries; in the select list of an ungrouped aggregate query with `WHERE`; other correlations (`<`, `OR`, outer columns outside those conditions, inner `ON`, `WITH`); correlated subqueries without an aggregate or with `GROUP BY`, `HAVING`, `DISTINCT`, `ORDER BY` or `LIMIT`; multiple columns, possibly multiple rows, mixed temporal types and `opaque` operands |
| Date/time literals: `DATE '…'`, `TIMESTAMP[(p)] '…'`, `TIMESTAMPTZ '…'`, `TIMESTAMP WITH[OUT] TIME ZONE '…'`, `'…'::type`, `CAST('…' AS type)`, typed `NULL` (`NULL::date`, `CAST(NULL AS int)`) | Other literal casts (`'5'::int`, `1.5::text`), other casts of a date/time column to another type, qualified type names (`pg_catalog.date`), `now()`, `CURRENT_DATE`/`CURRENT_TIMESTAMP`, `time`/`timetz` |
| A date/time value `+` or `-` a constant interval (`INTERVAL '7 days'`, `'7 days'::interval`, `make_interval(...)`), `date_trunc(unit, source[, zone])`, `date_bin(stride, source, origin)`, `EXTRACT(field FROM source)` and casts from one date/time type to another, over constants and columns. `timestamp - timestamp` compared with an interval | [Some of these](#dates--times) in a time zone with recurring daylight saving time, `INTERVAL` columns and results, `date - date`, `date + 1`, `date_part`, ISO 8601 intervals |
| Numeric literals: `1.5`, `.5`, `5.`, `1e3`, `1_000.5`, integers beyond `bigint`, `'…'::numeric[(p[,s])]`, `CAST('…' AS numeric)`, `NUMERIC '…'`/`DECIMAL '…'`/`DEC '…'`, `int` ↔ `numeric` literal casts (`5::numeric`, `1.5::int`), typed `NULL` (`NULL::numeric(10,2)`) | Casts between `numeric` and `bool` or date/time types |
| Casts of columns and expressions among integer types and `numeric[(p[,s])]` (`quantity::numeric`, `COUNT(*)::numeric`, `price::int`, `(price + fee)::numeric(10,2)`, `SUM(price::int)`), and `bool` to `bool`. [Cast errors](#exact-numerics-numeric) are not checked. | Casts of columns and expressions to or from `text`, casts between `bool` and a number, `varchar(n)` |
| `elem <@ range` and `range @> elem` over a constant `daterange`/`tsrange`/`tstzrange` | Range-typed columns, range bounds that reference columns, range-to-range operators, `numrange` |
";

#[cfg(test)]
mod tests {
    use crate::{Dialect, TextSpan, parse_schema_toml};

    #[test]
    fn default_repairs_keep_original_token_spans() {
        let dialect = Dialect::default();
        assert_eq!(dialect.name(), "postgres");
        for (sql, rejected) in [
            ("SELECT α == 1 FROM t", "=="),
            ("SELECT n NOT NULL FROM t", "NOT"),
            ("SELECT 42kg FROM t", "42kg"),
            ("SELECT \"\" FROM t", "\"\""),
        ] {
            let error = dialect.check_sql_syntax(sql).unwrap_err();
            assert_eq!(
                error.span(),
                Some(TextSpan { offset: sql.find(rejected).unwrap(), len: rejected.len() }),
                "{sql}"
            );
        }
    }

    #[test]
    fn omitted_and_explicit_selection_preserve_names_and_extensions() {
        let tables = "tables = [{name='t', columns=[{name='N', type='int'}]}]";
        let default = parse_schema_toml(tables).unwrap();
        let explicit =
            parse_schema_toml(&format!("{tables}\n[session]\ndialect='postgres'")).unwrap();
        for sql in [
            r#"SELECT "N" ISNULL AS x FROM T"#,
            "SELECT 1::numeric AS n FROM public.t ORDER BY n DESC LIMIT 1",
            r#"SELECT "N" FROM t WHERE "N" BETWEEN 1 AND 2"#,
        ] {
            let expected = default.lower_sql(sql).unwrap();
            let actual = explicit.lower_sql(sql).unwrap();
            assert_eq!(actual.plan, expected.plan, "{sql}");
        }
        for schema in [default, explicit] {
            assert!(schema.lower_sql("SELECT n FROM t").is_err());
        }
    }
}
