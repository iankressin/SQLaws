use sqlws_ir::{CellValue, Numeric, SqlType};

use crate::call::{Call, Value};
use crate::example::{Example, ExampleTable, text};
use crate::law::LawDoc;
use crate::laws::counts::{
    BY_FILTERED, CountKind, NumericCase, QueryCase, TableCase, Tables, filtered,
};
use crate::shared::totals::Compare;

#[derive(Debug, Clone)]
pub(crate) struct PreservesCount;

impl CountKind for PreservesCount {
    const DOC: LawDoc = LawDoc {
        name: "preserves_count",
        meaning: "The output has as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` equals that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the count holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s.",
    };
    const COMPARE: Compare = Compare::Equal;

    fn examples() -> Vec<Example> {
        let mut examples = TRANSACTIONS.table_examples(&TRANSACTIONS.counting(), ROWS);
        examples.extend(TRANSACTIONS.table_examples(&TRANSACTIONS.summing(), SUMS));
        examples.extend(TRANSACTIONS.numeric_examples("1.5", NUMERIC).into_iter().flatten());
        let counting = TRANSACTIONS.counting();
        examples.extend(TRANSACTIONS.query_examples("hash", &filtered(counting.clone()), FILTERED));
        examples.extend(TRANSACTIONS.query_examples("hash", &counting, WHERE_WITHOUT_FILTERED));
        examples.extend(by_block_examples());
        examples.extend(by_two_keys_examples());
        examples.extend(by_numeric_key_examples().into_iter().flatten());
        examples.extend(TRANSACTIONS.by_filtered_examples("block_hash", BY_FILTERED_CASES));
        examples
    }
}

const TRANSACTIONS: Tables = Tables {
    law: PreservesCount::DOC.name,
    input: "transactions",
    flag: "status",
    output: "tx_count",
};

const ROWS: &[TableCase] = &[
    ("both_empty", &[], &[], true),
    ("one_row_each", &[1], &[Some(7)], true),
    ("duplicate_rows", &[1, 1], &[None, None], true),
    ("lost_row", &[1, 2], &[Some(7)], false),
    ("extra_row", &[1], &[Some(7), Some(7)], false),
];

const SUMS: &[TableCase] = &[
    ("sum_equals_rows", &[1, 1, 1], &[Some(2), Some(1)], true),
    ("null_sum_reads_as_zero", &[], &[None], true),
    ("null_cell_is_skipped", &[1, 1], &[Some(2), None], true),
    ("sum_short_by_one", &[1, 1], &[Some(1)], false),
];

const NUMERIC: &[NumericCase] = &[("numeric_sum", &[1, 1, 1], true)];

const FILTERED: &[QueryCase] = &[
    (
        "filtered_skips_null_and_false",
        &[(Some(1), Some(1)), (Some(2), None), (Some(3), Some(0))],
        &[Some(1)],
        true,
    ),
    (
        "filtered_keeps_duplicates",
        &[(Some(1), Some(1)), (Some(1), Some(1))],
        &[Some(1), Some(1)],
        true,
    ),
    ("filtered_empty_table", &[], &[], true),
];

const WHERE_WITHOUT_FILTERED: &[QueryCase] =
    &[("where_without_filtered", &[(Some(1), Some(1)), (Some(2), Some(0))], &[Some(1)], false)];

const BY_FILTERED_CASES: &[QueryCase] = &[BY_FILTERED, ("by_filtered_empty", &[], &[], true)];

struct KeyedSite {
    transactions: &'static [(&'static str, SqlType)],
    out: &'static [(&'static str, SqlType)],
    output_column: Option<&'static str>,
    by: &'static [(&'static str, &'static str)],
}

const BY_BLOCK: KeyedSite = KeyedSite {
    transactions: &[("block_hash", SqlType::Text), ("status", SqlType::Int)],
    out: &[("hash", SqlType::Text), ("tx_count", SqlType::Int)],
    output_column: Some("tx_count"),
    by: &[("block_hash", "hash")],
};

const BY_TWO_KEYS: KeyedSite = KeyedSite {
    transactions: &[("token", SqlType::Text), ("interval", SqlType::Int)],
    out: &[("token", SqlType::Text), ("interval", SqlType::Int)],
    output_column: None,
    by: &[("token", "token"), ("interval", "interval")],
};

const BY_NUMERIC_KEY: KeyedSite = KeyedSite {
    transactions: &[("k", SqlType::Int)],
    out: &[("k", SqlType::Numeric)],
    output_column: None,
    by: &[("k", "k")],
};

fn by_block_examples() -> Vec<Example> {
    let site = &BY_BLOCK;
    let (b1, b2, null) = (text("b1"), text("b2"), CellValue::Null);
    let one = CellValue::Int(1);
    let block = |hash: &CellValue, count: i128| vec![hash.clone(), CellValue::Int(count)];
    vec![
        keyed_example("by_sum_both_empty", site, vec![], vec![], true),
        keyed_example(
            "by_sum_matches_with_zero_block",
            site,
            vec![block(&b1, 1), block(&b1, 1)],
            vec![block(&b1, 2), block(&b2, 0)],
            true,
        ),
        keyed_example("by_sum_count_star_extra_block", site, vec![], vec![block(&b1, 1)], false),
        keyed_example("by_sum_missing_block", site, vec![block(&b1, 1)], vec![], false),
        keyed_example(
            "by_sum_null_key_matches",
            site,
            vec![block(&null, 1), block(&null, 2)],
            vec![block(&null, 2)],
            true,
        ),
        keyed_example(
            "by_sum_null_key_only_in_input",
            site,
            vec![vec![null.clone(), one.clone()]],
            vec![],
            false,
        ),
        keyed_example("by_sum_null_key_only_in_output", site, vec![], vec![vec![null, one]], false),
    ]
}

fn by_two_keys_examples() -> Vec<Example> {
    let site = &BY_TWO_KEYS;
    let row = |token: Option<&str>, interval: i128| {
        vec![token.map_or(CellValue::Null, text), CellValue::Int(interval)]
    };
    vec![
        keyed_example(
            "by_two_keys_match",
            site,
            vec![row(Some("a"), 1), row(Some("a"), 1), row(None, 1)],
            vec![row(Some("a"), 1), row(Some("a"), 1), row(None, 1)],
            true,
        ),
        keyed_example(
            "by_two_keys_swapped",
            site,
            vec![row(Some("a"), 1), row(Some("b"), 2)],
            vec![row(Some("a"), 2), row(Some("b"), 1)],
            false,
        ),
    ]
}

fn by_numeric_key_examples() -> Option<Vec<Example>> {
    let site = &BY_NUMERIC_KEY;
    let two = CellValue::Numeric(Numeric::from_i64(2));
    let two_and_a_half = CellValue::Numeric(Numeric::parse_output("2.5").ok()?);
    Some(vec![
        keyed_example(
            "by_int_and_numeric_keys_match",
            site,
            vec![vec![CellValue::Int(2)], vec![CellValue::Int(2)]],
            vec![vec![two.clone()], vec![two]],
            true,
        ),
        keyed_example(
            "by_int_and_numeric_keys_differ",
            site,
            vec![vec![CellValue::Int(2)]],
            vec![vec![two_and_a_half]],
            false,
        ),
    ])
}

fn keyed_call(site: &KeyedSite) -> Call {
    let call = TRANSACTIONS.counting().with("by", Value::pairs(site.by));
    match site.output_column {
        Some(output_column) => call.with("output_column", Value::column(output_column)),
        None => call,
    }
}

fn keyed_example(
    name: &'static str,
    site: &KeyedSite,
    transactions: Vec<Vec<CellValue>>,
    out: Vec<Vec<CellValue>>,
    holds: bool,
) -> Example {
    let transactions = ExampleTable::public("transactions", site.transactions, transactions);
    let out = ExampleTable::public("out", site.out, out);
    Example::new(name, vec![transactions], out, keyed_call(site), holds)
}
