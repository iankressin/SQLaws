use sqlws_ir::{CellValue, SqlType};

use crate::call::Value;
use crate::counts::{
    BTC, BY_FILTERED, CountKind, ETH, KeyedCase, NumericCase, SOL, TableCase, Tables, filtered,
};
use crate::example::{Example, ExampleTable, column, int_cell, select_where};
use crate::law::LawDoc;
use crate::shared::logic::{eq, int};
use crate::shared::totals::Compare;

#[derive(Debug, Clone)]
pub(crate) struct AtMostOnce;

impl CountKind for AtMostOnce {
    const DOC: LawDoc = LawDoc {
        name: "at_most_once",
        meaning: "The output has at most as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` is at most that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the bound holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `kept_groups = true`, which needs `by`, only the key groups that the output has are compared; a missing group never exceeds the bound, so no verdict changes. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s.",
    };
    const COMPARE: Compare = Compare::OutputAtMost;

    fn examples() -> Vec<Example> {
        let mut examples = TOKENS.table_examples(&TOKENS.counting(), ROWS);
        examples.extend(TOKENS.table_examples(&TOKENS.summing(), SUMS));
        examples.extend(TOKENS.numeric_examples("1.25", NUMERIC).into_iter().flatten());
        examples.extend(FILTERED.iter().map(weight_example));
        examples.extend(TOKENS.by_sum_examples(("symbol", "token"), BY_SUM));
        examples.extend(TOKENS.by_filtered_examples("symbol", &[BY_FILTERED]));
        examples.extend(TOKENS.by_kept_groups_examples(("symbol", "token"), BY_KEPT_GROUPS));
        examples
    }
}

const TOKENS: Tables = Tables::tokens(AtMostOnce::DOC.name);

const ROWS: &[TableCase] = &[
    ("both_empty", &[], &[], true),
    ("fewer_output_rows", &[1, 2], &[Some(7)], true),
    ("empty_output_from_non_empty_input", &[1, 2], &[], true),
    ("equal_duplicate_rows", &[1, 1], &[None, None], true),
    ("extra_output_row_fails", &[1], &[Some(7), Some(7)], false),
];

const SUMS: &[TableCase] = &[
    ("sum_below_row_count", &[1, 1, 1], &[Some(1), Some(1)], true),
    ("null_sum_reads_as_zero", &[1], &[None], true),
    ("null_cell_is_skipped", &[1, 1], &[Some(2), None], true),
    ("negative_sum_passes", &[], &[Some(-2)], true),
    ("sum_exceeds_rows_fails", &[1, 1], &[Some(2), Some(1)], false),
];

const NUMERIC: &[NumericCase] = &[
    ("numeric_sum_below_count", &[1, 1, 1], true),
    ("numeric_sum_above_count_fails", &[1, 1], false),
];

type WeightCase = (&'static str, &'static [(Option<i128>, i128)], &'static [i128], bool);

const FILTERED: &[WeightCase] = &[
    ("filtered_empty_table", &[], &[], true),
    ("filtered_skips_null_and_false", &[(Some(1), 1), (None, 5), (Some(0), 5)], &[1], true),
    ("filtered_keeps_duplicates", &[(Some(1), 1), (Some(1), 1)], &[1, 1], true),
    ("filtered_tightens_bound_and_fails", &[(Some(1), 2), (Some(0), 10)], &[2], false),
];

const BY_SUM: &[KeyedCase] = &[
    ("by_sum_both_empty", &[], &[], true),
    (
        "by_sum_dropped_and_zero_keys_pass",
        &[(BTC, 1), (BTC, 1), (ETH, 1)],
        &[(BTC, 1), (SOL, 0)],
        true,
    ),
    ("by_sum_negative_extra_key_passes", &[], &[(SOL, -2)], true),
    ("by_sum_exceeds_key_fails", &[(BTC, 1)], &[(BTC, 2)], false),
    ("by_sum_extra_key_positive_fails", &[], &[(BTC, 1)], false),
    ("by_sum_null_key_dropped_passes", &[(None, 1), (None, 1)], &[], true),
    ("by_sum_null_key_only_in_output_fails", &[], &[(None, 1)], false),
];

const BY_KEPT_GROUPS: &[KeyedCase] = &[
    ("by_kept_groups_lost_key", &[(BTC, 1), (ETH, 1)], &[(BTC, 1)], true),
    ("by_kept_groups_exceeds_key_fails", &[(BTC, 1)], &[(BTC, 2)], false),
    ("by_kept_groups_extra_key_fails", &[(BTC, 1)], &[(SOL, 1)], false),
];

fn weight_example(&(name, tokens, weights, holds): &WeightCase) -> Example {
    let rows =
        tokens.iter().map(|&(active, weight)| vec![int_cell(active), CellValue::Int(weight)]);
    let columns = [("active", SqlType::Int), ("weight", SqlType::Int)];
    let listed_tokens = ExampleTable::public("listed_tokens", &columns, rows.collect());
    let out_rows = weights.iter().map(|weight| vec![CellValue::Int(*weight)]).collect();
    let out = ExampleTable::public("out", &[("weight", SqlType::Int)], out_rows);
    let query = select_where("listed_tokens", "t", &["weight"], eq(column("active"), int(1)));
    let call = filtered(TOKENS.counting().with("output_column", Value::column("weight")));
    Example::new(name, vec![listed_tokens], out, call, holds).with_query(query)
}
