use std::iter;

use sqlws_ir::{CellValue, ColumnName, LawName, Numeric, Probe, SqlType, TableName};

use crate::call::{Args, Call, Value};
use crate::example::{Example, ExampleTable, column, select_where};
use crate::host::TableRef;
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::shared::logic::{eq, int};
use crate::shared::options::by::{By, candidate_keys};
use crate::shared::options::filtered::Filtered;
use crate::shared::totals::{Compare, InputSide, Measure, Totals, summable};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

#[derive(Debug, Clone)]
pub(crate) struct PreservesCount {
    totals: Totals,
}

impl Law for PreservesCount {
    const DOC: LawDoc = LawDoc {
        name: "preserves_count",
        meaning: "The output has as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` equals that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the count holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s.",
    };
    const PARAMS: Params = Params {
        positional: &[Param::OptionalArrow(
            &Param::Table { table: "input_table", schema: "input_schema" },
            &Param::Column("output_column"),
        )],
        options: &[Param::KeyMap("by"), Param::Flag("filtered")],
        subject: SubjectFields::OUTPUT,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let table = args.table("input_table", "input_schema")?;
        let output_column = args.optional_column("output_column")?;
        let by = args.key_map("by")?;
        let filtered = args.flag("filtered")?;
        let rows = site.host.relation(&table)?;
        let output = output_measure(site, output_column)?;
        let filter = Filtered::bind(&law(), site, &rows, filtered)?;
        let by = By::bind(&law(), &rows, site.subject, by)?;
        let input = InputSide { table, filter, measure: Measure::Rows };
        let totals = Totals::bind(site, input, output, by, Compare::Equal)?;
        Ok(Self { totals })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        self.totals.probes(site)
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        self.totals.holds(world)
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        let outputs: Vec<ColumnName> = site
            .subject
            .columns()
            .columns
            .iter()
            .filter(|output| summable(output.ty.sql))
            .map(|output| output.name.clone())
            .collect();
        site.tables()
            .iter()
            .flat_map(|table| {
                let rows = candidate(table);
                let sums = outputs.iter().map(move |output| {
                    candidate(table).with("output_column", Value::Column(output.clone()))
                });
                iter::once(rows).chain(sums)
            })
            .chain(keyed_candidates(site, outputs.first()))
            .collect()
    }

    fn examples() -> Vec<Example> {
        let mut examples = vec![
            table_example("both_empty", &[], counts(&[]), counting(), true),
            table_example("one_row_each", &[1], counts(&[Some(7)]), counting(), true),
            table_example("duplicate_rows", &[1, 1], counts(&[None, None]), counting(), true),
            table_example("lost_row", &[1, 2], counts(&[Some(7)]), counting(), false),
            table_example("extra_row", &[1], counts(&[Some(7), Some(7)]), counting(), false),
            table_example(
                "sum_equals_rows",
                &[1, 1, 1],
                counts(&[Some(2), Some(1)]),
                summing(),
                true,
            ),
            table_example("null_sum_reads_as_zero", &[], counts(&[None]), summing(), true),
            table_example(
                "null_cell_is_skipped",
                &[1, 1],
                counts(&[Some(2), None]),
                summing(),
                true,
            ),
            table_example("sum_short_by_one", &[1, 1], counts(&[Some(1)]), summing(), false),
        ];
        examples.extend(numeric_sum());
        examples.extend([
            query_example(
                "filtered_skips_null_and_false",
                &[(1, Some(1)), (2, None), (3, Some(0))],
                &[1],
                filtered(counting()),
                true,
            ),
            query_example(
                "filtered_keeps_duplicates",
                &[(1, Some(1)), (1, Some(1))],
                &[1, 1],
                filtered(counting()),
                true,
            ),
            query_example("filtered_empty_table", &[], &[], filtered(counting()), true),
            query_example(
                "where_without_filtered",
                &[(1, Some(1)), (2, Some(0))],
                &[1],
                counting(),
                false,
            ),
        ]);
        examples.extend(by_block_examples());
        examples.extend(by_two_keys_examples());
        examples.extend(by_numeric_key_examples().into_iter().flatten());
        examples.extend(by_filtered_examples());
        examples
    }
}

fn law() -> LawName {
    LawName::new(PreservesCount::DOC.name)
}

fn output_measure(site: &Site<'_>, output_column: Option<ColumnName>) -> Result<Measure, LawError> {
    let Some(column) = output_column else {
        return Ok(Measure::Rows);
    };
    let not_summable =
        |actual| LawError::NotSummable { law: law(), column: column.clone(), actual };
    Measure::sum(site.subject, column.clone(), not_summable)
}

fn keyed_candidates(site: &Site<'_>, first_output: Option<&ColumnName>) -> Vec<Call> {
    site.tables()
        .into_iter()
        .flat_map(|table| {
            let Ok(rows) = site.host.relation(&TableRef::of(&table)) else {
                return Vec::new();
            };
            let keys = candidate_keys(&rows, site.subject);
            let summed = first_output.zip(keys.first()).map(|(output, first_key)| {
                candidate(&table)
                    .with("output_column", Value::Column(output.clone()))
                    .with("by", Value::Pairs(first_key.clone()))
            });
            keys.iter()
                .map(|key| candidate(&table).with("by", Value::Pairs(key.clone())))
                .chain(summed)
                .collect()
        })
        .collect()
}

fn candidate(table: &TableName) -> Call {
    Call::new(law())
        .with("input_table", Value::Table(table.name().clone()))
        .with("input_schema", Value::Schema(table.schema().clone()))
}

fn counting() -> Call {
    Call::new(law()).with("input_table", Value::table("transactions"))
}

fn summing() -> Call {
    counting().with("output_column", Value::column("tx_count"))
}

fn filtered(call: Call) -> Call {
    call.with("filtered", Value::Flag(true))
}

fn counts(cells: &[Option<i128>]) -> ExampleTable {
    out(SqlType::Int, cells.iter().map(|cell| cell.map_or(CellValue::Null, CellValue::Int)))
}

fn out(ty: SqlType, cells: impl Iterator<Item = CellValue>) -> ExampleTable {
    ExampleTable::public("out", &[("tx_count", ty)], cells.map(|cell| vec![cell]).collect())
}

fn numeric_sum() -> Option<Example> {
    let half = CellValue::Numeric(Numeric::parse_output("1.5").ok()?);
    let out = out(SqlType::Numeric, [half.clone(), half].into_iter());
    Some(table_example("numeric_sum", &[1, 1, 1], out, summing(), true))
}

fn table_example(
    name: &'static str,
    statuses: &[i128],
    out: ExampleTable,
    call: Call,
    holds: bool,
) -> Example {
    let rows = statuses.iter().map(|status| vec![CellValue::Int(*status)]).collect();
    let transactions = ExampleTable::public("transactions", &[("status", SqlType::Int)], rows);
    Example {
        name,
        subject: out.name.clone(),
        tables: vec![transactions, out],
        query: None,
        call,
        holds,
    }
}

fn query_example(
    name: &'static str,
    transactions: &[(i128, Option<i128>)],
    hashes: &[i128],
    call: Call,
    holds: bool,
) -> Example {
    let rows = transactions
        .iter()
        .map(|(hash, status)| {
            vec![CellValue::Int(*hash), status.map_or(CellValue::Null, CellValue::Int)]
        })
        .collect();
    let columns = [("hash", SqlType::Int), ("status", SqlType::Int)];
    let transactions = ExampleTable::public("transactions", &columns, rows);
    let out_rows = hashes.iter().map(|hash| vec![CellValue::Int(*hash)]).collect();
    let out = ExampleTable::public("out", &[("hash", SqlType::Int)], out_rows);
    let query = select_where("transactions", "t", &["hash"], eq(column("status"), int(1)));
    Example {
        name,
        subject: out.name.clone(),
        tables: vec![transactions, out],
        query: Some(query),
        call,
        holds,
    }
}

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

fn by_filtered_examples() -> Vec<Example> {
    let per_block = filtered(counting()).with("by", Value::pairs(&[("block_hash", "block_hash")]));
    let cell = |value: Option<i128>| value.map_or(CellValue::Null, CellValue::Int);
    let row = |hash: Option<i128>, status: Option<i128>| vec![cell(hash), cell(status)];
    vec![
        keyed_query_example(
            "by_filtered_skips_null_and_false",
            vec![
                row(Some(1), Some(1)),
                row(Some(1), None),
                row(Some(2), Some(0)),
                row(None, Some(1)),
            ],
            vec![vec![cell(Some(1))], vec![cell(None)]],
            per_block.clone(),
            true,
        ),
        keyed_query_example("by_filtered_empty", vec![], vec![], per_block, true),
    ]
}

fn keyed_call(site: &KeyedSite) -> Call {
    let call = counting().with("by", Value::pairs(site.by));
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
    Example {
        name,
        subject: out.name.clone(),
        tables: vec![transactions, out],
        query: None,
        call: keyed_call(site),
        holds,
    }
}

fn keyed_query_example(
    name: &'static str,
    transactions: Vec<Vec<CellValue>>,
    out: Vec<Vec<CellValue>>,
    call: Call,
    holds: bool,
) -> Example {
    let columns = [("block_hash", SqlType::Int), ("status", SqlType::Int)];
    let transactions = ExampleTable::public("transactions", &columns, transactions);
    let out = ExampleTable::public("out", &[("block_hash", SqlType::Int)], out);
    let query = select_where("transactions", "t", &["block_hash"], eq(column("status"), int(1)));
    Example {
        name,
        subject: out.name.clone(),
        tables: vec![transactions, out],
        query: Some(query),
        call,
        holds,
    }
}

fn text(value: &str) -> CellValue {
    CellValue::Text(value.to_owned())
}
