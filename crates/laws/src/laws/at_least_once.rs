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
pub(crate) struct AtLeastOnce {
    totals: Totals,
}

impl Law for AtLeastOnce {
    const DOC: LawDoc = LawDoc {
        name: "at_least_once",
        meaning: "The output has at least as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` is at least that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the bound holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s.",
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
        let totals = Totals::bind(site, input, output, by, Compare::OutputAtLeast)?;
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
        let mut examples = row_examples();
        examples.extend(sum_examples());
        examples.extend(numeric_examples().into_iter().flatten());
        examples.extend(filtered_examples());
        examples.push(where_without_filtered());
        examples.extend(by_sum_examples());
        examples.push(by_filtered_example());
        examples
    }
}

fn law() -> LawName {
    LawName::new(AtLeastOnce::DOC.name)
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
    Call::new(law()).with("input_table", Value::table("listed_tokens"))
}

fn summing() -> Call {
    counting().with("output_column", Value::column("match_count"))
}

fn filtered(call: Call) -> Call {
    call.with("filtered", Value::Flag(true))
}

fn counts(cells: &[Option<i128>]) -> ExampleTable {
    out(SqlType::Int, cells.iter().map(|cell| cell.map_or(CellValue::Null, CellValue::Int)))
}

fn out(ty: SqlType, cells: impl Iterator<Item = CellValue>) -> ExampleTable {
    ExampleTable::public("out", &[("match_count", ty)], cells.map(|cell| vec![cell]).collect())
}

fn row_examples() -> Vec<Example> {
    vec![
        table_example("both_empty", &[], counts(&[]), counting(), true),
        table_example("more_output_rows", &[1], counts(&[Some(7), Some(7)]), counting(), true),
        table_example("non_empty_output_from_empty_input", &[], counts(&[None]), counting(), true),
        table_example("equal_duplicate_rows", &[1, 1], counts(&[None, None]), counting(), true),
        table_example("dropped_row_fails", &[1, 2], counts(&[Some(7)]), counting(), false),
    ]
}

fn sum_examples() -> Vec<Example> {
    vec![
        table_example("sum_above_row_count", &[1, 1], counts(&[Some(2), Some(2)]), summing(), true),
        table_example("null_sum_on_empty_input_passes", &[], counts(&[None]), summing(), true),
        table_example("null_cell_is_skipped", &[1, 1], counts(&[Some(3), None]), summing(), true),
        table_example("null_sum_on_non_empty_input_fails", &[1], counts(&[None]), summing(), false),
        table_example(
            "negative_sum_on_empty_input_fails",
            &[],
            counts(&[Some(-1)]),
            summing(),
            false,
        ),
        table_example("sum_short_by_one_fails", &[1, 1], counts(&[Some(1)]), summing(), false),
    ]
}

fn numeric_examples() -> Option<Vec<Example>> {
    let one_and_a_quarter = CellValue::Numeric(Numeric::parse_output("1.25").ok()?);
    let two_rows = || out(SqlType::Numeric, iter::repeat_n(one_and_a_quarter.clone(), 2));
    Some(vec![
        table_example("numeric_sum_above_count", &[1, 1], two_rows(), summing(), true),
        table_example("numeric_sum_below_count_fails", &[1, 1, 1], two_rows(), summing(), false),
    ])
}

fn table_example(
    name: &'static str,
    actives: &[i128],
    out: ExampleTable,
    call: Call,
    holds: bool,
) -> Example {
    let rows = actives.iter().map(|active| vec![CellValue::Int(*active)]).collect();
    let listed_tokens = ExampleTable::public("listed_tokens", &[("active", SqlType::Int)], rows);
    Example {
        name,
        subject: out.name.clone(),
        tables: vec![listed_tokens, out],
        query: None,
        call,
        holds,
    }
}

fn filtered_examples() -> Vec<Example> {
    let call = filtered(counting());
    vec![
        symbol_example("filtered_empty_table", &[], &[], call.clone(), true),
        symbol_example(
            "filtered_skips_null_and_false",
            &[(1, Some(1)), (2, None), (3, Some(0))],
            &[1],
            call.clone(),
            true,
        ),
        symbol_example(
            "filtered_keeps_duplicates",
            &[(1, Some(1)), (1, Some(1))],
            &[1, 1],
            call,
            true,
        ),
    ]
}

fn where_without_filtered() -> Example {
    let listed_tokens = &[(1, Some(1)), (2, Some(0))];
    symbol_example("where_without_filtered_fails", listed_tokens, &[1], counting(), false)
}

fn symbol_example(
    name: &'static str,
    listed_tokens: &[(i128, Option<i128>)],
    symbols: &[i128],
    call: Call,
    holds: bool,
) -> Example {
    let rows = listed_tokens
        .iter()
        .map(|(symbol, active)| {
            vec![CellValue::Int(*symbol), active.map_or(CellValue::Null, CellValue::Int)]
        })
        .collect();
    let columns = [("symbol", SqlType::Int), ("active", SqlType::Int)];
    let listed_tokens = ExampleTable::public("listed_tokens", &columns, rows);
    let out_rows = symbols.iter().map(|symbol| vec![CellValue::Int(*symbol)]).collect();
    let out = ExampleTable::public("out", &[("symbol", SqlType::Int)], out_rows);
    let query = select_where("listed_tokens", "t", &["symbol"], eq(column("active"), int(1)));
    Example {
        name,
        subject: out.name.clone(),
        tables: vec![listed_tokens, out],
        query: Some(query),
        call,
        holds,
    }
}

fn by_sum_examples() -> Vec<Example> {
    let row = |symbol: Option<&str>, count: i128| {
        vec![symbol.map_or(CellValue::Null, text), CellValue::Int(count)]
    };
    let (btc, sol) = (Some("btc"), Some("sol"));
    vec![
        by_sum_example("by_sum_both_empty", vec![], vec![], true),
        by_sum_example(
            "by_sum_fanout_and_extra_key_pass",
            vec![row(btc, 1)],
            vec![row(btc, 2), row(sol, 1)],
            true,
        ),
        by_sum_example("by_sum_missing_key_fails", vec![row(btc, 1)], vec![], false),
        by_sum_example(
            "by_sum_short_key_fails",
            vec![row(btc, 1), row(btc, 1)],
            vec![row(btc, 1)],
            false,
        ),
        by_sum_example("by_sum_negative_extra_key_fails", vec![], vec![row(sol, -1)], false),
        by_sum_example("by_sum_null_key_extra_passes", vec![], vec![row(None, 1)], true),
        by_sum_example("by_sum_null_key_dropped_fails", vec![row(None, 1)], vec![], false),
    ]
}

fn by_sum_example(
    name: &'static str,
    listed_tokens: Vec<Vec<CellValue>>,
    out: Vec<Vec<CellValue>>,
    holds: bool,
) -> Example {
    let input_columns = [("symbol", SqlType::Text), ("active", SqlType::Int)];
    let output_columns = [("token", SqlType::Text), ("match_count", SqlType::Int)];
    let listed_tokens = ExampleTable::public("listed_tokens", &input_columns, listed_tokens);
    let out = ExampleTable::public("out", &output_columns, out);
    Example {
        name,
        subject: out.name.clone(),
        tables: vec![listed_tokens, out],
        query: None,
        call: summing().with("by", Value::pairs(&[("symbol", "token")])),
        holds,
    }
}

fn by_filtered_example() -> Example {
    let cell = |value: Option<i128>| value.map_or(CellValue::Null, CellValue::Int);
    let row = |symbol: Option<i128>, active: Option<i128>| vec![cell(symbol), cell(active)];
    let listed_tokens =
        vec![row(Some(1), Some(1)), row(Some(1), None), row(Some(2), Some(0)), row(None, Some(1))];
    let columns = [("symbol", SqlType::Int), ("active", SqlType::Int)];
    let listed_tokens = ExampleTable::public("listed_tokens", &columns, listed_tokens);
    let out_rows = vec![vec![cell(Some(1))], vec![cell(None)]];
    let out = ExampleTable::public("out", &[("symbol", SqlType::Int)], out_rows);
    let query = select_where("listed_tokens", "t", &["symbol"], eq(column("active"), int(1)));
    Example {
        name: "by_filtered_skips_null_and_false",
        subject: out.name.clone(),
        tables: vec![listed_tokens, out],
        query: Some(query),
        call: filtered(counting()).with("by", Value::pairs(&[("symbol", "symbol")])),
        holds: true,
    }
}

fn text(value: &str) -> CellValue {
    CellValue::Text(value.to_owned())
}
