use sqlws_frontend::FrontendError;

use crate::common::{assert_unsupported, columns, ir_source, lower_err, lower_ok, rows, span_text};
use crate::temporal_named_zones::{assert_where_sections, split_sections};

const LEDGER: &str = "
ledger(id int not null, amount numeric(10,2), fee numeric, label text, flag bool, posted_on date)
";

/// Every `## heading` section holds `condition | predicate` rows: the WHERE `condition` of
/// `SELECT id FROM ledger` lowers to the filter `predicate`.
const WHERE_CONDITIONS: &str = "
## untyped_strings_read_as_numeric_only_beside_numeric_operands
amount = '1.5' | amount = NUMERIC '1.5'
'1.50' = amount | NUMERIC '1.5' = amount
amount < '  -0.010  ' | amount < NUMERIC '-0.01'
fee <> 'NaN' | fee != NUMERIC 'NaN'
fee >= '-Infinity' | fee >= NUMERIC '-Infinity'
'Infinity' > fee | NUMERIC 'Infinity' > fee
fee <= '000.000' | fee <= NUMERIC '0'
amount BETWEEN '1' AND '2.5' | (amount >= NUMERIC '1') AND (amount <= NUMERIC '2.5')
'1.25' NOT BETWEEN fee AND amount | NOT ((NUMERIC '1.25' >= fee) AND (NUMERIC '1.25' <= amount))
NULL::numeric = '1.5' | NULL::NUMERIC = NUMERIC '1.5'
'7' < NULL::decimal(5,2) | NUMERIC '7' < NULL::NUMERIC
1.5 = '1.50' | NUMERIC '1.5' = NUMERIC '1.5'
label = '1.5' | label = '1.5'
## untyped_strings_added_to_numeric_operands_read_as_numeric
amount + '0.5' > fee | (amount + NUMERIC '0.5') > fee
'0.5' + amount > fee | (NUMERIC '0.5' + amount) > fee
fee - '1' < amount | (fee - NUMERIC '1') < amount
1.5 + '2.5' = fee | (NUMERIC '1.5' + NUMERIC '2.5') = fee
NULL::numeric + '1' IS NULL | (NULL::NUMERIC + NUMERIC '1') IS NULL
(amount + fee) - '2' = 0 | ((amount + fee) - NUMERIC '2') = 0
(id + amount) + '1.5' = fee | ((id + amount) + NUMERIC '1.5') = fee
-fee + '1' = amount | ((-fee) + NUMERIC '1') = amount
## arithmetic_results_take_numeric_type_from_any_numeric_operand
(amount + fee) = '1.5' | (amount + fee) = NUMERIC '1.5'
(id + amount) = '1.5' | (id + amount) = NUMERIC '1.5'
'1.5' = (fee - id) | NUMERIC '1.5' = (fee - id)
-amount < '0' | (-amount) < NUMERIC '0'
-(id - fee) >= '-1.25' | (-(id - fee)) >= NUMERIC '-1.25'
(id + 1.5) = '3' | (id + NUMERIC '1.5') = NUMERIC '3'
## integer_and_numeric_operands_compare_and_add_without_rewriting
id = 1.5 | id = NUMERIC '1.5'
id < amount | id < amount
amount = 1 | amount = 1
fee >= id | fee >= id
NULL::int = 1.5 | NULL::INT = NUMERIC '1.5'
NULL::numeric = 1 | NULL::NUMERIC = 1
id + amount > 0 | (id + amount) > 0
id BETWEEN 0.5 AND fee | (id >= NUMERIC '0.5') AND (id <= fee)
## numeric_constants_follow_postgres_typing
fee = 1_000 | fee = 1000
fee = .5 | fee = NUMERIC '0.5'
fee = 5. | fee = NUMERIC '5'
fee = 0.000 | fee = NUMERIC '0'
fee = 00012.3400 | fee = NUMERIC '12.34'
fee = 9223372036854775807 | fee = 9223372036854775807
fee = 9223372036854775808 | fee = NUMERIC '9223372036854775808'
fee = 9_223_372_036_854_775_808 | fee = NUMERIC '9223372036854775808'
fee = -9223372036854775809 | fee = NUMERIC '-9223372036854775809'
fee = 123456789012345678901234567890 | fee = NUMERIC '123456789012345678901234567890'
id = -9223372036854775808 | id = -9223372036854775808
id = -(9223372036854775808) | id = -9223372036854775808
id = -((9223372036854775808)) | id = -9223372036854775808
id = -9_223_372_036_854_775_808 | id = -9223372036854775808
fee = -1.5 | fee = NUMERIC '-1.5'
fee = -(1.5) | fee = NUMERIC '-1.5'
fee = - -1.5 | fee = NUMERIC '1.5'
fee = -0.0 | fee = NUMERIC '0'
id = -5 | id = (-5)
## scientific_underscored_and_inf_numeric_literals_parse
fee = 1e3 | fee = NUMERIC '1000'
fee = 1.5E-3 | fee = NUMERIC '0.0015'
fee = 1_000.5 | fee = NUMERIC '1000.5'
fee = '1_000.5'::numeric | fee = NUMERIC '1000.5'
fee = ' inf '::numeric | fee = NUMERIC 'Infinity'
fee = '0x1F'::numeric | fee = NUMERIC '31'
id = -09223372036854775808 | id = -9223372036854775808
fee = -(-9223372036854775808) | fee = NUMERIC '9223372036854775808'
fee = (- -1)::numeric | fee = NUMERIC '1'
fee = (-(-1))::numeric | fee = NUMERIC '1'
## literal_casts_to_numeric_apply_the_typmod
fee = '1.5'::numeric | fee = NUMERIC '1.5'
fee = ' 1.5 '::numeric | fee = NUMERIC '1.5'
fee = '1.005'::numeric(5,2) | fee = NUMERIC '1.01'
fee = '-1.005'::numeric(5,2) | fee = NUMERIC '-1.01'
fee = '1.004'::numeric(5,2) | fee = NUMERIC '1'
fee = '0.0012'::numeric(3,5) | fee = NUMERIC '0.0012'
fee = '12000'::numeric(2,-3) | fee = NUMERIC '12000'
fee = '12500'::numeric(2,-3) | fee = NUMERIC '13000'
fee = '1.5'::numeric(1) | fee = NUMERIC '2'
fee = '0.5'::numeric(2,2) | fee = NUMERIC '0.5'
fee = 'NaN'::numeric(3,1) | fee = NUMERIC 'NaN'
fee = 'Infinity'::numeric | fee = NUMERIC 'Infinity'
fee = '-Infinity'::numeric | fee = NUMERIC '-Infinity'
fee = CAST('1.5' AS dec) | fee = NUMERIC '1.5'
fee = CAST('1.25' AS decimal(2,1)) | fee = NUMERIC '1.3'
fee = NUMERIC '1.5' | fee = NUMERIC '1.5'
fee = DECIMAL(5,2) '1.234' | fee = NUMERIC '1.23'
fee = DEC '7' | fee = NUMERIC '7'
fee = 5::numeric | fee = NUMERIC '5'
fee = 5::numeric(5,2) | fee = NUMERIC '5'
fee = (-1)::numeric | fee = NUMERIC '-1'
fee = (-1)::numeric(5,2) | fee = NUMERIC '-1'
fee = -1::numeric | fee = NUMERIC '-1'
fee = (-9223372036854775808)::numeric | fee = NUMERIC '-9223372036854775808'
fee = 1.25::numeric(2,1) | fee = NUMERIC '1.3'
fee = (-1.25)::numeric(2,1) | fee = NUMERIC '-1.3'
fee = 'NaN'::numeric::numeric(2,1) | fee = NUMERIC 'NaN'
fee = NULL::numeric(5,2) | fee = NULL::NUMERIC
fee = NULL::int::numeric | fee = NULL::NUMERIC
fee = NULL::text::numeric(3) | fee = NULL::NUMERIC
## literal_casts_from_numeric_to_integers_round_half_away_from_zero
id = 1.5::int | id = 2
id = 2.5::smallint | id = 3
id = (-2.5)::bigint | id = -3
id = -2.5::int | id = (-3)
id = 1.4999::integer | id = 1
id = '2.5'::numeric::int8 | id = 3
id = 32767.4::smallint | id = 32767
id = (-32768.5)::bigint | id = -32769
id = 9223372036854775807.4::bigint | id = 9223372036854775807
id = (-9223372036854775808.4)::bigint | id = -9223372036854775808
## plain_numeric_casts_of_numeric_columns_are_no_ops
fee::numeric = 1 | fee = 1
amount::numeric > 0 | amount > 0
CAST(amount AS decimal) <= fee::dec | amount <= fee
";

#[test]
fn numeric_where_conditions_lower_like_postgres() {
    assert_where_sections(LEDGER, "SELECT id FROM ledger", WHERE_CONDITIONS);
}

#[test]
fn arithmetic_and_sum_results_take_numeric_types() {
    let arithmetic = lower_ok(
        LEDGER,
        "SELECT amount + fee AS a, id + amount AS b, -amount AS c, id + id AS d, 1.5 + 1 AS e, \
         -1.5 AS f, id - 1 AS g, -(id + fee) AS h FROM ledger",
    );
    assert_eq!(
        columns(&arithmetic.output_schema.columns),
        "a numeric, b numeric, c numeric, d int not null, e numeric not null, f numeric not null, \
         g int not null, h numeric"
    );
    let sums = lower_ok(
        LEDGER,
        "SELECT id, SUM(amount) AS total, SUM(fee) AS fees, COUNT(fee) AS n FROM ledger GROUP BY id",
    );
    assert_eq!(
        columns(&sums.output_schema.columns),
        "id int not null, total numeric, fees numeric, n int not null"
    );
    let plan = lower_ok(LEDGER, "SELECT SUM(amount) AS total FROM ledger WHERE amount > '0'").plan;
    assert_eq!(
        plan.to_string(),
        "Project [total AS total]\n  Aggregate [aggs: SUM(amount) AS total]\n    \
         Filter [amount > NUMERIC '0']\n      Scan public.ledger"
    );
}

/// Every `## heading` section holds `condition | span | message` rows: lowering `SELECT id FROM
/// ledger WHERE {condition}` fails with the Postgres numeric error `message`, spanning `span`.
const NUMERIC_ERRORS: &str = r#"
## conversion_errors
fee = 'abc'::numeric | 'abc' | invalid input syntax for type numeric: "abc"
fee = NUMERIC '' | '' | invalid input syntax for type numeric: ""
fee = '1.2.3'::numeric(5,2) | '1.2.3' | invalid input syntax for type numeric: "1.2.3"
amount = 'abc' | 'abc' | invalid input syntax for type numeric: "abc"
'' < fee | '' | invalid input syntax for type numeric: ""
amount + 'x' > 0 | 'x' | invalid input syntax for type numeric: "x"
NULL::numeric = 'bogus' | 'bogus' | invalid input syntax for type numeric: "bogus"
fee BETWEEN '1' AND 'two' | 'two' | invalid input syntax for type numeric: "two"
fee = '1000'::numeric(3,0) | '1000' | numeric field overflow: A field with precision 3, scale 0 must round to an absolute value less than 10^3.
fee = '9.995'::numeric(3,2) | '9.995' | numeric field overflow: A field with precision 3, scale 2 must round to an absolute value less than 10^1.
fee = '0.995'::numeric(2,2) | '0.995' | numeric field overflow: A field with precision 2, scale 2 must round to an absolute value less than 1.
fee = 1000::numeric(3) | 1000 | numeric field overflow: A field with precision 3, scale 0 must round to an absolute value less than 10^3.
fee = 'Infinity'::numeric(5,2) | 'Infinity' | numeric field overflow: A field with precision 5, scale 2 cannot hold an infinite value.
fee = '-Infinity'::numeric(1000) | '-Infinity' | numeric field overflow: A field with precision 1000, scale 0 cannot hold an infinite value.
id = 'NaN'::numeric::int | 'NaN' | cannot convert NaN to integer
id = 'Infinity'::numeric::bigint | 'Infinity' | cannot convert infinity to bigint
id = 32767.5::smallint | 32767.5 | smallint out of range
id = 2147483647.5::int | 2147483647.5 | integer out of range
id = (-2147483648.5)::int4 | 2147483648.5 | integer out of range
id = 9223372036854775807.5::bigint | 9223372036854775807.5 | bigint out of range
id = 9223372036854775808::int8 | 9223372036854775808 | bigint out of range
## invalid_typmods_fail_before_the_operand_is_read
fee = NULL::numeric(0,0) | NULL | NUMERIC precision 0 must be between 1 and 1000
fee = NULL::numeric(0) | NULL | NUMERIC precision 0 must be between 1 and 1000
fee = 'abc'::numeric(1001) | 'abc' | NUMERIC precision 1001 must be between 1 and 1000
fee = CAST(1 AS decimal(5,1001)) | 1 | NUMERIC scale 1001 must be between -1000 and 1000
fee = 1.5::dec(5,-1001) | 1.5 | NUMERIC scale -1001 must be between -1000 and 1000
"#;

#[test]
fn numeric_errors_repeat_postgres_messages_and_spans() {
    for (_, table) in split_sections(NUMERIC_ERRORS) {
        for [condition, spanned, message] in rows(table) {
            let sql = format!("SELECT id FROM ledger WHERE {condition}");
            let err = lower_err(LEDGER, &sql);
            assert!(matches!(err, FrontendError::InvalidNumeric { .. }), "`{sql}`: {err:?}");
            assert_eq!(err.to_string(), message, "`{sql}`");
            assert_eq!(span_text(&sql, &err), spanned, "`{sql}`");
        }
    }
    let err = lower_err(LEDGER, "SELECT NULL::numeric(0,0) AS n FROM ledger");
    assert_eq!(err.to_string(), "NUMERIC precision 0 must be between 1 and 1000");
}

const INVALID_NUMERIC_CASTS: &str = "
SELECT 1.5::bool AS f FROM ledger | 1.5 | cannot cast type NUMERIC to BOOL
SELECT 1.5::date AS d FROM ledger | 1.5 | cannot cast type NUMERIC to DATE
SELECT 'NaN'::numeric::timestamptz AS t FROM ledger | 'NaN' | cannot cast type NUMERIC to TIMESTAMPTZ
SELECT DATE '2026-01-01'::numeric AS n FROM ledger | '2026-01-01' | cannot cast type DATE to NUMERIC
SELECT TRUE::numeric AS n FROM ledger | TRUE | cannot cast type BOOL to NUMERIC
SELECT FALSE::decimal(5,2) AS n FROM ledger | FALSE | cannot cast type BOOL to NUMERIC
";

#[test]
fn casts_postgres_lacks_between_numeric_and_bool_or_temporal_types_are_invalid() {
    for [sql, spanned, message] in rows(INVALID_NUMERIC_CASTS) {
        let err = lower_err(LEDGER, sql);
        assert!(matches!(err, FrontendError::InvalidCast { .. }), "`{sql}`: {err:?}");
        assert_eq!(err.to_string(), message, "`{sql}`");
        assert_eq!(span_text(sql, &err), spanned, "`{sql}`");
    }
}

const UNMODELLED_NUMERIC_CASTS: &str = "
SELECT 1.5::text AS t FROM ledger | cast of NUMERIC literal to TEXT | 1.5
SELECT fee::numeric(5,2) AS n FROM ledger | cast of column `fee` to NUMERIC | fee
SELECT id::numeric AS n FROM ledger | cast of column `id` to NUMERIC | id
SELECT fee::int AS n FROM ledger | cast of column `fee` to INT | fee
SELECT (fee + 1)::numeric AS n FROM ledger | cast of a non-constant expression to NUMERIC | fee + 1
SELECT NULL::decimal unsigned AS n FROM ledger | cast to DECIMAL UNSIGNED | NULL
SELECT NULL::bignumeric AS n FROM ledger | cast to BIGNUMERIC | NULL
";

#[test]
fn unmodelled_numeric_casts_are_unsupported() {
    for [sql, construct, spanned] in rows(UNMODELLED_NUMERIC_CASTS) {
        assert_unsupported(sql, &lower_err(LEDGER, sql), construct, spanned);
    }
}

/// An untyped string beside a non-numeric operand keeps its text reading, so `id + '1.5'` is a
/// type mismatch.
const MISMATCHED_OPERAND_TYPES: &str = "
label = 1.5 | type mismatch in equality comparison: expected TEXT, found NUMERIC
posted_on < fee | type mismatch in ordering comparison: expected DATE, found NUMERIC
fee + flag = 1 | type mismatch in arithmetic operand: expected NUMERIC, found BOOL
id + '1.5' = 0 | type mismatch in arithmetic operand: expected INT, found TEXT
";

#[test]
fn operands_still_type_check_against_other_types() {
    for [condition, message] in rows(MISMATCHED_OPERAND_TYPES) {
        let sql = format!("SELECT id FROM ledger WHERE {condition}");
        assert_eq!(ir_source(&lower_err(LEDGER, &sql)).to_string(), message, "`{sql}`");
    }
}
