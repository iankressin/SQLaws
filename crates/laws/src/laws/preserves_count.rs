use sqlws_ir::{CellValue, Numeric, SqlType};

use crate::call::Value;
use crate::counts::{
    BY_FILTERED, CountKind, KeyedCase, KeyedRows, NumericCase, QueryCase, TableCase, Tables,
    filtered,
};
use crate::example::{Example, ExampleTable};
use crate::law::LawDoc;
use crate::shared::totals::Compare;

#[derive(Debug, Clone)]
pub(crate) struct PreservesCount;

impl CountKind for PreservesCount {
    const DOC: LawDoc = LawDoc {
        name: "preserves_count",
        meaning: "The output has as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` equals that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the count holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `kept_groups = true`, which needs `by`, only the key groups that the output has are compared, so a group that `LIMIT` or `HAVING` drops does not break the law; an empty output passes. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s.",
    };
    const COMPARE: Compare = Compare::Equal;

    fn examples() -> Vec<Example> {
        let mut examples = TRANSACTIONS.table_examples(&TRANSACTIONS.counting(), ROWS);
        examples.extend(TRANSACTIONS.table_examples(&TRANSACTIONS.summing(), SUMS));
        examples.extend(TRANSACTIONS.numeric_examples("1.5", NUMERIC).into_iter().flatten());
        let counting = TRANSACTIONS.counting();
        examples.extend(TRANSACTIONS.query_examples("hash", &filtered(counting.clone()), FILTERED));
        examples.extend(TRANSACTIONS.query_examples("hash", &counting, WHERE_WITHOUT_FILTERED));
        examples.extend(TRANSACTIONS.by_sum_examples(("block_hash", "hash"), BY_BLOCK));
        examples.extend(by_two_keys_examples());
        examples.extend(by_numeric_key_examples().into_iter().flatten());
        examples.extend(TRANSACTIONS.by_filtered_examples("block_hash", BY_FILTERED_CASES));
        examples
            .extend(TRANSACTIONS.by_kept_groups_examples(("block_hash", "hash"), BY_KEPT_GROUPS));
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
        &[[Some(1), Some(1)], [Some(2), None], [Some(3), Some(0)]],
        &[Some(1)],
        true,
    ),
    ("filtered_keeps_duplicates", &[[Some(1), Some(1)]; 2], &[Some(1); 2], true),
    ("filtered_empty_table", &[], &[], true),
];

const WHERE_WITHOUT_FILTERED: &[QueryCase] =
    &[("where_without_filtered", &[[Some(1), Some(1)], [Some(2), Some(0)]], &[Some(1)], false)];

const BY_FILTERED_CASES: &[QueryCase] = &[BY_FILTERED, ("by_filtered_empty", &[], &[], true)];

const B1: Option<&str> = Some("b1");
const B2: Option<&str> = Some("b2");

const BY_BLOCK: &[KeyedCase] = &[
    ("by_sum_both_empty", &[], &[], true),
    ("by_sum_matches_with_zero_block", &[(B1, 1), (B1, 1)], &[(B1, 2), (B2, 0)], true),
    ("by_sum_count_star_extra_block", &[], &[(B1, 1)], false),
    ("by_sum_missing_block", &[(B1, 1)], &[], false),
    ("by_sum_null_key_matches", &[(None, 1), (None, 2)], &[(None, 2)], true),
    ("by_sum_null_key_only_in_input", &[(None, 1)], &[], false),
    ("by_sum_null_key_only_in_output", &[], &[(None, 1)], false),
];

const BY_KEPT_GROUPS: &[KeyedCase] = &[
    ("by_kept_groups_empty_output", &[(B1, 1)], &[], true),
    ("by_kept_groups_lost_block", &[(B1, 1), (B2, 1)], &[(B1, 1)], true),
    ("by_kept_groups_null_key_matches", &[(None, 1), (B1, 1)], &[(None, 1)], true),
    ("by_kept_groups_lost_null_key", &[(None, 1), (B1, 1)], &[(B1, 1)], true),
    ("by_kept_groups_count_too_low", &[(B1, 1), (B1, 1)], &[(B1, 1)], false),
    ("by_kept_groups_repeated_row", &[(B1, 1)], &[(B1, 1), (B1, 1)], false),
    ("by_kept_groups_extra_block", &[(B1, 1)], &[(B2, 1)], false),
];

const TOKEN_A: Option<&str> = Some("a");
const TOKEN_B: Option<&str> = Some("b");
const MATCHING_ROWS: KeyedRows = &[(TOKEN_A, 1), (TOKEN_A, 1), (None, 1)];

const BY_TWO_KEYS: &[KeyedCase] = &[
    ("by_two_keys_match", MATCHING_ROWS, MATCHING_ROWS, true),
    ("by_two_keys_swapped", &[(TOKEN_A, 1), (TOKEN_B, 2)], &[(TOKEN_A, 2), (TOKEN_B, 1)], false),
];

fn by_two_keys_examples() -> Vec<Example> {
    let keys = ["token", "interval"];
    let call = TRANSACTIONS
        .counting()
        .with("by", Value::pairs(&[("token", "token"), ("interval", "interval")]));
    TRANSACTIONS.keyed_examples(keys, keys, &call, BY_TWO_KEYS)
}

fn by_numeric_key_examples() -> Option<Vec<Example>> {
    let two = CellValue::Numeric(Numeric::from_i64(2));
    let two_and_a_half = CellValue::Numeric(Numeric::parse_output("2.5").ok()?);
    let call = TRANSACTIONS.counting().with("by", Value::pairs(&[("k", "k")]));
    let example = |name, keys: &[i128], out: &[&CellValue], holds| {
        let keys = keys.iter().map(|key| vec![CellValue::Int(*key)]).collect();
        let transactions = ExampleTable::public("transactions", &[("k", SqlType::Int)], keys);
        let out = out.iter().map(|&key| vec![key.clone()]).collect();
        let out = ExampleTable::public("out", &[("k", SqlType::Numeric)], out);
        Example::new(name, vec![transactions], out, call.clone(), holds)
    };
    Some(vec![
        example("by_int_and_numeric_keys_match", &[2, 2], &[&two, &two], true),
        example("by_int_and_numeric_keys_differ", &[2], &[&two_and_a_half], false),
    ])
}
