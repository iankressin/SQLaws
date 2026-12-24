use crate::counts::{
    BTC, BY_FILTERED, CountKind, KeyedCase, NumericCase, QueryCase, SOL, TableCase, Tables,
    filtered,
};
use crate::example::Example;
use crate::law::LawDoc;
use crate::shared::totals::Compare;

#[derive(Debug, Clone)]
pub(crate) struct AtLeastOnce;

impl CountKind for AtLeastOnce {
    const DOC: LawDoc = LawDoc {
        name: "at_least_once",
        meaning: "The output has at least as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` is at least that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the bound holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `kept_groups = true`, which needs `by`, only the key groups that the output has are compared, so a group that `LIMIT` or `HAVING` drops does not break the law; an empty output passes. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s.",
    };
    const COMPARE: Compare = Compare::OutputAtLeast;

    fn examples() -> Vec<Example> {
        let counting = TOKENS.counting();
        let mut examples = TOKENS.table_examples(&counting, ROWS);
        examples.extend(TOKENS.table_examples(&TOKENS.summing(), SUMS));
        examples.extend(TOKENS.numeric_examples("1.25", NUMERIC).into_iter().flatten());
        examples.extend(TOKENS.query_examples("symbol", &filtered(counting.clone()), FILTERED));
        examples.extend(TOKENS.query_examples("symbol", &counting, WHERE_WITHOUT_FILTERED));
        examples.extend(TOKENS.by_sum_examples(("symbol", "token"), BY_SUM));
        examples.extend(TOKENS.by_filtered_examples("symbol", &[BY_FILTERED]));
        examples.extend(TOKENS.by_kept_groups_examples(("symbol", "token"), BY_KEPT_GROUPS));
        examples
    }
}

const TOKENS: Tables = Tables::tokens(AtLeastOnce::DOC.name);

const ROWS: &[TableCase] = &[
    ("both_empty", &[], &[], true),
    ("more_output_rows", &[1], &[Some(7), Some(7)], true),
    ("non_empty_output_from_empty_input", &[], &[None], true),
    ("equal_duplicate_rows", &[1, 1], &[None, None], true),
    ("dropped_row_fails", &[1, 2], &[Some(7)], false),
];

const SUMS: &[TableCase] = &[
    ("sum_above_row_count", &[1, 1], &[Some(2), Some(2)], true),
    ("null_sum_on_empty_input_passes", &[], &[None], true),
    ("null_cell_is_skipped", &[1, 1], &[Some(3), None], true),
    ("null_sum_on_non_empty_input_fails", &[1], &[None], false),
    ("negative_sum_on_empty_input_fails", &[], &[Some(-1)], false),
    ("sum_short_by_one_fails", &[1, 1], &[Some(1)], false),
];

const NUMERIC: &[NumericCase] = &[
    ("numeric_sum_above_count", &[1, 1], true),
    ("numeric_sum_below_count_fails", &[1, 1, 1], false),
];

const FILTERED: &[QueryCase] = &[
    ("filtered_empty_table", &[], &[], true),
    (
        "filtered_skips_null_and_false",
        &[[Some(1), Some(1)], [Some(2), None], [Some(3), Some(0)]],
        &[Some(1)],
        true,
    ),
    ("filtered_keeps_duplicates", &[[Some(1), Some(1)]; 2], &[Some(1); 2], true),
];

const WHERE_WITHOUT_FILTERED: &[QueryCase] = &[(
    "where_without_filtered_fails",
    &[[Some(1), Some(1)], [Some(2), Some(0)]],
    &[Some(1)],
    false,
)];

const BY_SUM: &[KeyedCase] = &[
    ("by_sum_both_empty", &[], &[], true),
    ("by_sum_fanout_and_extra_key_pass", &[(BTC, 1)], &[(BTC, 2), (SOL, 1)], true),
    ("by_sum_missing_key_fails", &[(BTC, 1)], &[], false),
    ("by_sum_short_key_fails", &[(BTC, 1), (BTC, 1)], &[(BTC, 1)], false),
    ("by_sum_negative_extra_key_fails", &[], &[(SOL, -1)], false),
    ("by_sum_null_key_extra_passes", &[], &[(None, 1)], true),
    ("by_sum_null_key_dropped_fails", &[(None, 1)], &[], false),
];

const BY_KEPT_GROUPS: &[KeyedCase] = &[
    ("by_kept_groups_empty_output", &[(BTC, 1)], &[], true),
    ("by_kept_groups_lost_key", &[(BTC, 1), (SOL, 1)], &[(BTC, 1)], true),
    ("by_kept_groups_lost_null_key", &[(None, 1), (BTC, 1)], &[(BTC, 1)], true),
    ("by_kept_groups_short_key_fails", &[(BTC, 1), (BTC, 1)], &[(BTC, 1)], false),
    ("by_kept_groups_negative_extra_key_fails", &[(BTC, 1)], &[(SOL, -1)], false),
];
