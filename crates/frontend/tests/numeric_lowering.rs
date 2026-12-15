#![cfg(test)]

use sqlws_frontend::{
    CastType, FrontendError, IntegerTarget, LoweredQuery, NumericError, parse_and_lower_sql,
    parse_schema_toml,
};
use sqlws_ir::{
    IrError, NumericFieldOverflow, NumericTypmod, NumericTypmodError, OutputColumn,
    RelationalExpression, SqlType, TypeContext,
};

const SCHEMA_TOML: &str = r#"
[[tables]]
name = "ledger"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "amount", type = "numeric(10,2)" },
  { name = "fee", type = "numeric" },
  { name = "label", type = "text" },
  { name = "flag", type = "bool" },
  { name = "posted_on", type = "date" },
]
"#;

fn lower(sql: &str) -> Result<LoweredQuery, FrontendError> {
    let schema = parse_schema_toml(SCHEMA_TOML).expect("schema should parse");
    parse_and_lower_sql(sql, schema.catalog(), schema.session())
}

fn lower_ok(sql: &str) -> LoweredQuery {
    lower(sql).unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"))
}

fn lower_err(sql: &str) -> FrontendError {
    lower(sql).expect_err("query should fail lowering")
}

fn filter_predicate(plan: &RelationalExpression) -> String {
    match plan {
        RelationalExpression::Filter { predicate, .. } => predicate.to_string(),
        RelationalExpression::Project { input, .. }
        | RelationalExpression::Limit { input, .. }
        | RelationalExpression::Distinct { input }
        | RelationalExpression::Aggregate { input, .. }
        | RelationalExpression::Rename { input, .. } => filter_predicate(input),
        RelationalExpression::Scan { .. } | RelationalExpression::Join { .. } => {
            panic!("expected a Filter in {plan}")
        }
    }
}

fn assert_where_cases(cases: &[(&str, &str)]) {
    for (condition, expected) in cases {
        let lowered = lower_ok(&format!("SELECT id FROM ledger WHERE {condition}"));
        assert_eq!(filter_predicate(&lowered.plan), *expected, "`{condition}`");
    }
}

fn span_text<'s>(sql: &'s str, err: &FrontendError) -> &'s str {
    let span = err.span().unwrap_or_else(|| panic!("expected a span on {err:?}"));
    &sql[span.offset..span.offset + span.len]
}

fn schema_summary(columns: &[OutputColumn]) -> Vec<(&str, SqlType, bool)> {
    columns.iter().map(|col| (col.name.as_str(), col.ty, col.nullable)).collect()
}

fn typmod(precision: u16, scale: i16) -> NumericTypmod {
    NumericTypmod::new(precision, scale).expect("valid typmod")
}

fn assert_numeric_error(condition: &str, expected: &NumericError, spanned: &str) {
    let sql = format!("SELECT id FROM ledger WHERE {condition}");
    let err = lower_err(&sql);
    let FrontendError::InvalidNumeric { source, .. } = &err else {
        panic!("expected InvalidNumeric for `{sql}`, got {err:?}");
    };
    assert_eq!(source, expected, "`{sql}`");
    assert_eq!(err.to_string(), expected.to_string(), "`{sql}`");
    assert_eq!(span_text(&sql, &err), spanned, "`{sql}`");
}

fn invalid_syntax(input: &str) -> NumericError {
    NumericError::InvalidSyntax { input: input.to_owned() }
}

#[test]
fn untyped_strings_compared_with_numeric_operands_read_as_numeric() {
    assert_where_cases(&[
        ("amount = '1.5'", "amount = NUMERIC '1.5'"),
        ("'1.50' = amount", "NUMERIC '1.5' = amount"),
        ("amount < '  -0.010  '", "amount < NUMERIC '-0.01'"),
        ("fee <> 'NaN'", "fee != NUMERIC 'NaN'"),
        ("fee >= '-Infinity'", "fee >= NUMERIC '-Infinity'"),
        ("'Infinity' > fee", "NUMERIC 'Infinity' > fee"),
        ("fee <= '000.000'", "fee <= NUMERIC '0'"),
        ("amount BETWEEN '1' AND '2.5'", "(amount >= NUMERIC '1') AND (amount <= NUMERIC '2.5')"),
        (
            "'1.25' NOT BETWEEN fee AND amount",
            "NOT ((NUMERIC '1.25' >= fee) AND (NUMERIC '1.25' <= amount))",
        ),
        ("NULL::numeric = '1.5'", "NULL::NUMERIC = NUMERIC '1.5'"),
        ("'7' < NULL::decimal(5,2)", "NUMERIC '7' < NULL::NUMERIC"),
        ("1.5 = '1.50'", "NUMERIC '1.5' = NUMERIC '1.5'"),
    ]);
}

#[test]
fn untyped_strings_added_to_numeric_operands_read_as_numeric() {
    assert_where_cases(&[
        ("amount + '0.5' > fee", "(amount + NUMERIC '0.5') > fee"),
        ("'0.5' + amount > fee", "(NUMERIC '0.5' + amount) > fee"),
        ("fee - '1' < amount", "(fee - NUMERIC '1') < amount"),
        ("1.5 + '2.5' = fee", "(NUMERIC '1.5' + NUMERIC '2.5') = fee"),
        ("NULL::numeric + '1' IS NULL", "(NULL::NUMERIC + NUMERIC '1') IS NULL"),
        ("(amount + fee) - '2' = 0", "((amount + fee) - NUMERIC '2') = 0"),
        ("(id + amount) + '1.5' = fee", "((id + amount) + NUMERIC '1.5') = fee"),
        ("-fee + '1' = amount", "((-fee) + NUMERIC '1') = amount"),
    ]);
}

#[test]
fn arithmetic_results_take_numeric_type_from_any_numeric_operand() {
    assert_where_cases(&[
        ("(amount + fee) = '1.5'", "(amount + fee) = NUMERIC '1.5'"),
        ("(id + amount) = '1.5'", "(id + amount) = NUMERIC '1.5'"),
        ("'1.5' = (fee - id)", "NUMERIC '1.5' = (fee - id)"),
        ("-amount < '0'", "(-amount) < NUMERIC '0'"),
        ("-(id - fee) >= '-1.25'", "(-(id - fee)) >= NUMERIC '-1.25'"),
        ("(id + 1.5) = '3'", "(id + NUMERIC '1.5') = NUMERIC '3'"),
    ]);
    let lowered = lower_ok(
        "SELECT amount + fee AS a, id + amount AS b, -amount AS c, id + id AS d, 1.5 + 1 AS e, \
         -1.5 AS f, id - 1 AS g, -(id + fee) AS h FROM ledger",
    );
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("a", SqlType::Numeric, true),
            ("b", SqlType::Numeric, true),
            ("c", SqlType::Numeric, true),
            ("d", SqlType::Int, false),
            ("e", SqlType::Numeric, false),
            ("f", SqlType::Numeric, false),
            ("g", SqlType::Int, false),
            ("h", SqlType::Numeric, true),
        ]
    );
}

#[test]
fn integer_and_numeric_operands_compare_and_add_without_rewriting() {
    assert_where_cases(&[
        ("id = 1.5", "id = NUMERIC '1.5'"),
        ("id < amount", "id < amount"),
        ("amount = 1", "amount = 1"),
        ("fee >= id", "fee >= id"),
        ("NULL::int = 1.5", "NULL::INT = NUMERIC '1.5'"),
        ("NULL::numeric = 1", "NULL::NUMERIC = 1"),
        ("id + amount > 0", "(id + amount) > 0"),
        ("id BETWEEN 0.5 AND fee", "(id >= NUMERIC '0.5') AND (id <= fee)"),
    ]);
}

#[test]
fn untyped_strings_beside_non_numeric_operands_keep_their_existing_reading() {
    assert_where_cases(&[("label = '1.5'", "label = '1.5'")]);
    let err = lower_err("SELECT id FROM ledger WHERE id + '1.5' = 0");
    let FrontendError::Ir { source, .. } = &err else {
        panic!("expected an IR error, got {err:?}");
    };
    assert_eq!(
        source,
        &IrError::TypeMismatch {
            expected: SqlType::Int,
            actual: SqlType::Text,
            context: TypeContext::ArithmeticOperand,
        }
    );
}

#[test]
fn numeric_constants_follow_postgres_typing() {
    assert_where_cases(&[
        ("fee = 1_000", "fee = 1000"),
        ("fee = .5", "fee = NUMERIC '0.5'"),
        ("fee = 5.", "fee = NUMERIC '5'"),
        ("fee = 0.000", "fee = NUMERIC '0'"),
        ("fee = 00012.3400", "fee = NUMERIC '12.34'"),
        ("fee = 9223372036854775807", "fee = 9223372036854775807"),
        ("fee = 9223372036854775808", "fee = NUMERIC '9223372036854775808'"),
        ("fee = 9_223_372_036_854_775_808", "fee = NUMERIC '9223372036854775808'"),
        ("fee = -9223372036854775809", "fee = NUMERIC '-9223372036854775809'"),
        ("fee = 123456789012345678901234567890", "fee = NUMERIC '123456789012345678901234567890'"),
        ("id = -9223372036854775808", "id = -9223372036854775808"),
        ("id = -(9223372036854775808)", "id = -9223372036854775808"),
        ("id = -((9223372036854775808))", "id = -9223372036854775808"),
        ("id = -9_223_372_036_854_775_808", "id = -9223372036854775808"),
        ("fee = -1.5", "fee = NUMERIC '-1.5'"),
        ("fee = -(1.5)", "fee = NUMERIC '-1.5'"),
        ("fee = - -1.5", "fee = NUMERIC '1.5'"),
        ("fee = -0.0", "fee = NUMERIC '0'"),
        ("id = -5", "id = (-5)"),
    ]);
}

#[test]
fn literal_casts_to_numeric_apply_the_typmod() {
    assert_where_cases(&[
        ("fee = '1.5'::numeric", "fee = NUMERIC '1.5'"),
        ("fee = ' 1.5 '::numeric", "fee = NUMERIC '1.5'"),
        ("fee = '1.005'::numeric(5,2)", "fee = NUMERIC '1.01'"),
        ("fee = '-1.005'::numeric(5,2)", "fee = NUMERIC '-1.01'"),
        ("fee = '1.004'::numeric(5,2)", "fee = NUMERIC '1'"),
        ("fee = '0.0012'::numeric(3,5)", "fee = NUMERIC '0.0012'"),
        ("fee = '12000'::numeric(2,-3)", "fee = NUMERIC '12000'"),
        ("fee = '12500'::numeric(2,-3)", "fee = NUMERIC '13000'"),
        ("fee = '1.5'::numeric(1)", "fee = NUMERIC '2'"),
        ("fee = '0.5'::numeric(2,2)", "fee = NUMERIC '0.5'"),
        ("fee = 'NaN'::numeric(3,1)", "fee = NUMERIC 'NaN'"),
        ("fee = 'Infinity'::numeric", "fee = NUMERIC 'Infinity'"),
        ("fee = '-Infinity'::numeric", "fee = NUMERIC '-Infinity'"),
        ("fee = CAST('1.5' AS dec)", "fee = NUMERIC '1.5'"),
        ("fee = CAST('1.25' AS decimal(2,1))", "fee = NUMERIC '1.3'"),
        ("fee = NUMERIC '1.5'", "fee = NUMERIC '1.5'"),
        ("fee = DECIMAL(5,2) '1.234'", "fee = NUMERIC '1.23'"),
        ("fee = DEC '7'", "fee = NUMERIC '7'"),
        ("fee = 5::numeric", "fee = NUMERIC '5'"),
        ("fee = 5::numeric(5,2)", "fee = NUMERIC '5'"),
        ("fee = (-1)::numeric", "fee = NUMERIC '-1'"),
        ("fee = (-1)::numeric(5,2)", "fee = NUMERIC '-1'"),
        ("fee = -1::numeric", "fee = NUMERIC '-1'"),
        ("fee = (-9223372036854775808)::numeric", "fee = NUMERIC '-9223372036854775808'"),
        ("fee = 1.25::numeric(2,1)", "fee = NUMERIC '1.3'"),
        ("fee = (-1.25)::numeric(2,1)", "fee = NUMERIC '-1.3'"),
        ("fee = 'NaN'::numeric::numeric(2,1)", "fee = NUMERIC 'NaN'"),
        ("fee = NULL::numeric(5,2)", "fee = NULL::NUMERIC"),
        ("fee = NULL::int::numeric", "fee = NULL::NUMERIC"),
        ("fee = NULL::text::numeric(3)", "fee = NULL::NUMERIC"),
    ]);
}

#[test]
fn literal_casts_from_numeric_to_integers_round_half_away_from_zero() {
    assert_where_cases(&[
        ("id = 1.5::int", "id = 2"),
        ("id = 2.5::smallint", "id = 3"),
        ("id = (-2.5)::bigint", "id = -3"),
        ("id = -2.5::int", "id = (-3)"),
        ("id = 1.4999::integer", "id = 1"),
        ("id = '2.5'::numeric::int8", "id = 3"),
        ("id = 32767.4::smallint", "id = 32767"),
        ("id = (-32768.5)::bigint", "id = -32769"),
        ("id = 9223372036854775807.4::bigint", "id = 9223372036854775807"),
        ("id = (-9223372036854775808.4)::bigint", "id = -9223372036854775808"),
    ]);
}

#[test]
fn numeric_conversion_errors_repeat_postgres_messages() {
    let overflow = |precision, scale| {
        NumericError::FieldOverflow(NumericFieldOverflow::Magnitude(typmod(precision, scale)))
    };
    let infinite = |precision, scale| {
        NumericError::FieldOverflow(NumericFieldOverflow::Infinite(typmod(precision, scale)))
    };
    let out_of_range = |target| NumericError::IntegerOutOfRange { target };
    let cases = [
        ("fee = 'abc'::numeric", invalid_syntax("abc"), "'abc'"),
        ("fee = NUMERIC ''", invalid_syntax(""), "''"),
        ("fee = '1.2.3'::numeric(5,2)", invalid_syntax("1.2.3"), "'1.2.3'"),
        ("amount = 'abc'", invalid_syntax("abc"), "'abc'"),
        ("'' < fee", invalid_syntax(""), "''"),
        ("amount + 'x' > 0", invalid_syntax("x"), "'x'"),
        ("NULL::numeric = 'bogus'", invalid_syntax("bogus"), "'bogus'"),
        ("fee BETWEEN '1' AND 'two'", invalid_syntax("two"), "'two'"),
        ("fee = '1000'::numeric(3,0)", overflow(3, 0), "'1000'"),
        ("fee = '9.995'::numeric(3,2)", overflow(3, 2), "'9.995'"),
        ("fee = '0.995'::numeric(2,2)", overflow(2, 2), "'0.995'"),
        ("fee = 1000::numeric(3)", overflow(3, 0), "1000"),
        ("fee = 'Infinity'::numeric(5,2)", infinite(5, 2), "'Infinity'"),
        ("fee = '-Infinity'::numeric(1000)", infinite(1000, 0), "'-Infinity'"),
        (
            "id = 'NaN'::numeric::int",
            NumericError::NaNToInteger { target: IntegerTarget::Int },
            "'NaN'",
        ),
        (
            "id = 'Infinity'::numeric::bigint",
            NumericError::InfinityToInteger { target: IntegerTarget::BigInt },
            "'Infinity'",
        ),
        ("id = 32767.5::smallint", out_of_range(IntegerTarget::SmallInt), "32767.5"),
        ("id = 2147483647.5::int", out_of_range(IntegerTarget::Int), "2147483647.5"),
        ("id = (-2147483648.5)::int4", out_of_range(IntegerTarget::Int), "2147483648.5"),
        (
            "id = 9223372036854775807.5::bigint",
            out_of_range(IntegerTarget::BigInt),
            "9223372036854775807.5",
        ),
        (
            "id = 9223372036854775808::int8",
            out_of_range(IntegerTarget::BigInt),
            "9223372036854775808",
        ),
    ];
    for (condition, expected, spanned) in cases {
        assert_numeric_error(condition, &expected, spanned);
    }
}

#[test]
fn invalid_numeric_typmods_fail_before_the_operand_is_read() {
    let precision = |p| NumericError::InvalidTypmod(NumericTypmodError::PrecisionOutOfRange(p));
    let scale = |s| NumericError::InvalidTypmod(NumericTypmodError::ScaleOutOfRange(s));
    let cases = [
        ("fee = NULL::numeric(0,0)", precision(0), "NULL"),
        ("fee = NULL::numeric(0)", precision(0), "NULL"),
        ("fee = 'abc'::numeric(1001)", precision(1001), "'abc'"),
        ("fee = CAST(1 AS decimal(5,1001))", scale(1001), "1"),
        ("fee = 1.5::dec(5,-1001)", scale(-1001), "1.5"),
    ];
    for (condition, expected, spanned) in cases {
        assert_numeric_error(condition, &expected, spanned);
    }
    let err = lower_err("SELECT NULL::numeric(0,0) AS n FROM ledger");
    assert_eq!(err.to_string(), "NUMERIC precision 0 must be between 1 and 1000");
}

#[test]
fn casts_postgres_lacks_between_numeric_and_bool_or_temporal_types_are_invalid() {
    let cases = [
        ("SELECT 1.5::bool AS f FROM ledger", SqlType::Numeric, CastType::Bool, "1.5"),
        ("SELECT 1.5::date AS d FROM ledger", SqlType::Numeric, CastType::Date, "1.5"),
        (
            "SELECT 'NaN'::numeric::timestamptz AS t FROM ledger",
            SqlType::Numeric,
            CastType::TimestampTz,
            "'NaN'",
        ),
        (
            "SELECT DATE '2026-01-01'::numeric AS n FROM ledger",
            SqlType::Date,
            CastType::Numeric,
            "'2026-01-01'",
        ),
        ("SELECT TRUE::numeric AS n FROM ledger", SqlType::Bool, CastType::Numeric, "TRUE"),
        ("SELECT FALSE::decimal(5,2) AS n FROM ledger", SqlType::Bool, CastType::Numeric, "FALSE"),
    ];
    for (sql, from, to, spanned) in cases {
        let err = lower_err(sql);
        assert_eq!(err, FrontendError::InvalidCast { from, to, span: err.span() }, "`{sql}`");
        assert_eq!(err.to_string(), format!("cannot cast type {from} to {to}"), "`{sql}`");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

#[test]
fn unmodelled_numeric_casts_are_unsupported() {
    let cases = [
        ("SELECT 1.5::text AS t FROM ledger", "cast of NUMERIC literal to TEXT", "1.5"),
        ("SELECT fee::numeric(5,2) AS n FROM ledger", "cast of column `fee` to NUMERIC", "fee"),
        ("SELECT id::numeric AS n FROM ledger", "cast of column `id` to NUMERIC", "id"),
        ("SELECT fee::int AS n FROM ledger", "cast of column `fee` to INT", "fee"),
        (
            "SELECT (fee + 1)::numeric AS n FROM ledger",
            "cast of a non-constant expression to NUMERIC",
            "fee + 1",
        ),
        ("SELECT NULL::decimal unsigned AS n FROM ledger", "cast to DECIMAL UNSIGNED", "NULL"),
        ("SELECT NULL::bignumeric AS n FROM ledger", "cast to BIGNUMERIC", "NULL"),
    ];
    for (sql, construct, spanned) in cases {
        let err = lower_err(sql);
        assert_eq!(err.to_string(), format!("unsupported SQL construct: {construct}"), "`{sql}`");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

#[test]
fn plain_numeric_casts_of_numeric_columns_are_no_ops() {
    assert_where_cases(&[
        ("fee::numeric = 1", "fee = 1"),
        ("amount::numeric > 0", "amount > 0"),
        ("CAST(amount AS decimal) <= fee::dec", "amount <= fee"),
    ]);
}

#[test]
fn sum_of_a_numeric_column_is_a_nullable_numeric() {
    let lowered = lower_ok(
        "SELECT id, SUM(amount) AS total, SUM(fee) AS fees, COUNT(fee) AS n FROM ledger GROUP BY id",
    );
    assert_eq!(
        schema_summary(&lowered.output_schema.columns),
        vec![
            ("id", SqlType::Int, false),
            ("total", SqlType::Numeric, true),
            ("fees", SqlType::Numeric, true),
            ("n", SqlType::Int, false),
        ]
    );
    let plan = lower_ok("SELECT SUM(amount) AS total FROM ledger WHERE amount > '0'").plan;
    assert_eq!(
        plan.to_string(),
        "Project [total AS total]\n  Aggregate [aggs: SUM(amount) AS total]\n    \
         Filter [amount > NUMERIC '0']\n      Scan public.ledger"
    );
}

#[test]
fn numeric_operands_still_type_check_against_other_types() {
    let mismatch = |expected, actual, context| IrError::TypeMismatch { expected, actual, context };
    let cases = [
        ("label = 1.5", mismatch(SqlType::Text, SqlType::Numeric, TypeContext::EqualityComparison)),
        (
            "posted_on < fee",
            mismatch(SqlType::Date, SqlType::Numeric, TypeContext::OrderingComparison),
        ),
        (
            "fee + flag = 1",
            mismatch(SqlType::Numeric, SqlType::Bool, TypeContext::ArithmeticOperand),
        ),
    ];
    for (condition, expected) in cases {
        let sql = format!("SELECT id FROM ledger WHERE {condition}");
        let err = lower_err(&sql);
        let FrontendError::Ir { source, .. } = &err else {
            panic!("expected an IR error for `{sql}`, got {err:?}");
        };
        assert_eq!(source, &expected, "`{sql}`");
    }
}

#[test]
fn parses_scientific_underscored_and_inf_numeric_literals() {
    assert_where_cases(&[
        ("fee = 1e3", "fee = NUMERIC '1000'"),
        ("fee = 1.5E-3", "fee = NUMERIC '0.0015'"),
        ("fee = 1_000.5", "fee = NUMERIC '1000.5'"),
        ("fee = '1_000.5'::numeric", "fee = NUMERIC '1000.5'"),
        ("fee = ' inf '::numeric", "fee = NUMERIC 'Infinity'"),
        ("fee = '0x1F'::numeric", "fee = NUMERIC '31'"),
        ("id = -09223372036854775808", "id = -9223372036854775808"),
        ("fee = -(-9223372036854775808)", "fee = NUMERIC '9223372036854775808'"),
        ("fee = (- -1)::numeric", "fee = NUMERIC '1'"),
        ("fee = (-(-1))::numeric", "fee = NUMERIC '1'"),
    ]);
}
