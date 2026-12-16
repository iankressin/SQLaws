//! One law behind `preserves_count`, `at_most_once` and `at_least_once`, and the tables their
//! examples read.

use std::iter;
use std::marker::PhantomData;

use sqlws_ir::{CellValue, ColumnName, LawName, Numeric, Probe, SqlType, TableName};

use crate::call::{Args, Call, Value};
use crate::example::{Example, ExampleTable, column, int_cell, select_where, text};
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::shared::logic::{eq, int};
use crate::shared::options::by::{By, candidate_keys};
use crate::shared::options::filtered::Filtered;
use crate::shared::totals::{Compare, InputSide, Measure, Totals, summable_columns};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

/// What sets one count law apart: its doc, how the output total must compare with the input row
/// count, and its examples.
pub(crate) trait CountKind {
    const DOC: LawDoc;
    const COMPARE: Compare;
    fn examples() -> Vec<Example>;
}

/// A law comparing the output's row count, or the sum of one output column, with the row count of
/// an input table.
#[derive(Debug, Clone)]
pub(crate) struct Count<K> {
    totals: Totals,
    kind: PhantomData<K>,
}

impl<K: CountKind> Law for Count<K> {
    const DOC: LawDoc = K::DOC;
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
        let output = Self::output_measure(site, output_column)?;
        let filter = Filtered::bind(&Self::name(), site, &rows, filtered)?;
        let by = By::bind(&Self::name(), &rows, site.subject, by)?;
        let input = InputSide { table, filter, measure: Measure::Rows };
        let totals = Totals::bind(site, input, output, by, K::COMPARE)?;
        Ok(Self { totals, kind: PhantomData })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        self.totals.probes(site)
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        self.totals.holds(world)
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        let outputs = summable_columns(site.subject);
        site.tables()
            .iter()
            .flat_map(|table| {
                let rows = Self::candidate(table);
                let sums = outputs.iter().map(move |output| {
                    Self::candidate(table).with("output_column", Value::Column(output.clone()))
                });
                iter::once(rows).chain(sums)
            })
            .chain(Self::keyed_candidates(site, outputs.first()))
            .collect()
    }

    fn examples() -> Vec<Example> {
        K::examples()
    }
}

impl<K: CountKind> Count<K> {
    fn output_measure(
        site: &Site<'_>,
        output_column: Option<ColumnName>,
    ) -> Result<Measure, LawError> {
        let Some(column) = output_column else {
            return Ok(Measure::Rows);
        };
        let not_summable =
            |actual| LawError::NotSummable { law: Self::name(), column: column.clone(), actual };
        Measure::sum(site.subject, column.clone(), not_summable)
    }

    fn keyed_candidates(site: &Site<'_>, first_output: Option<&ColumnName>) -> Vec<Call> {
        site.relations()
            .into_iter()
            .flat_map(|(table, rows)| {
                let keys = candidate_keys(&rows, site.subject);
                let summed = first_output.zip(keys.first()).map(|(output, first_key)| {
                    Self::candidate(&table)
                        .with("output_column", Value::Column(output.clone()))
                        .with("by", Value::Pairs(first_key.clone()))
                });
                keys.iter()
                    .map(|key| Self::candidate(&table).with("by", Value::Pairs(key.clone())))
                    .chain(summed)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn candidate(table: &TableName) -> Call {
        Self::call()
            .with("input_table", Value::Table(table.name().clone()))
            .with("input_schema", Value::Schema(table.schema().clone()))
    }
}

/// An example's name, the input table's flags, the output's `int` counts, and whether it holds.
pub(crate) type TableCase = (&'static str, &'static [i128], &'static [Option<i128>], bool);

/// An example's name, the input's `(key, flag)` rows, the keys the query returns, and whether it
/// holds.
pub(crate) type QueryCase =
    (&'static str, &'static [(Option<i128>, Option<i128>)], &'static [Option<i128>], bool);

/// An example's name, the input table's flags, and whether it holds.
pub(crate) type NumericCase = (&'static str, &'static [i128], bool);

/// An example's name, the input's and the output's `(text key, int)` rows, and whether it holds.
pub(crate) type KeyedCase = (
    &'static str,
    &'static [(Option<&'static str>, i128)],
    &'static [(Option<&'static str>, i128)],
    bool,
);

pub(crate) const BTC: Option<&str> = Some("btc");
pub(crate) const ETH: Option<&str> = Some("eth");
pub(crate) const SOL: Option<&str> = Some("sol");

/// The example of `filtered = true` with `by` that every count law gives.
pub(crate) const BY_FILTERED: QueryCase = (
    "by_filtered_skips_null_and_false",
    &[(Some(1), Some(1)), (Some(1), None), (Some(2), Some(0)), (None, Some(1))],
    &[Some(1), None],
    true,
);

/// The tables of a count law's examples: `input`, with an `int` column `flag`, and `out`, whose
/// `int` column `output` holds counts to sum.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tables {
    pub(crate) law: &'static str,
    pub(crate) input: &'static str,
    pub(crate) flag: &'static str,
    pub(crate) output: &'static str,
}

impl Tables {
    pub(crate) const fn tokens(law: &'static str) -> Self {
        Self { law, input: "listed_tokens", flag: "active", output: "match_count" }
    }

    pub(crate) fn counting(self) -> Call {
        Call::new(LawName::new(self.law)).with("input_table", Value::table(self.input))
    }

    pub(crate) fn summing(self) -> Call {
        self.counting().with("output_column", Value::column(self.output))
    }

    pub(crate) fn table_examples(self, call: &Call, cases: &[TableCase]) -> Vec<Example> {
        let examples = cases.iter().map(|&(name, flags, counts, holds)| {
            let out = self.out(SqlType::Int, counts.iter().copied().map(int_cell));
            Example::new(name, vec![self.flags(flags)], out, call.clone(), holds)
        });
        examples.collect()
    }

    /// Examples whose output holds two copies of the `numeric` `count`.
    pub(crate) fn numeric_examples(
        self,
        count: &str,
        cases: &[NumericCase],
    ) -> Option<Vec<Example>> {
        let count = CellValue::Numeric(Numeric::parse_output(count).ok()?);
        let examples = cases.iter().map(|&(name, flags, holds)| {
            let out = self.out(SqlType::Numeric, iter::repeat_n(count.clone(), 2));
            Example::new(name, vec![self.flags(flags)], out, self.summing(), holds)
        });
        Some(examples.collect())
    }

    /// Examples over `SELECT key FROM input t WHERE flag = 1`, where `input` holds `(key, flag)`.
    pub(crate) fn query_examples(
        self,
        key: &'static str,
        call: &Call,
        cases: &[QueryCase],
    ) -> Vec<Example> {
        let columns = [(key, SqlType::Int), (self.flag, SqlType::Int)];
        let query = select_where(self.input, "t", &[key], eq(column(self.flag), int(1)));
        let examples = cases.iter().map(|&(name, rows, keys, holds)| {
            let rows = rows.iter().map(|&(key, flag)| vec![int_cell(key), int_cell(flag)]);
            let input = ExampleTable::public(self.input, &columns, rows.collect());
            let keys = keys.iter().map(|&key| vec![int_cell(key)]).collect();
            let out = ExampleTable::public("out", &[(key, SqlType::Int)], keys);
            Example::new(name, vec![input], out, call.clone(), holds).with_query(query.clone())
        });
        examples.collect()
    }

    /// Query examples whose filtered row count holds per `key`.
    pub(crate) fn by_filtered_examples(
        self,
        key: &'static str,
        cases: &[QueryCase],
    ) -> Vec<Example> {
        let call = filtered(self.counting()).with("by", Value::pairs(&[(key, key)]));
        self.query_examples(key, &call, cases)
    }

    /// Examples summing `out(output_key, output)` per `input(input_key, flag)` key.
    pub(crate) fn by_sum_examples(
        self,
        (input_key, output_key): (&'static str, &'static str),
        cases: &[KeyedCase],
    ) -> Vec<Example> {
        let call = self.summing().with("by", Value::pairs(&[(input_key, output_key)]));
        self.keyed_examples([input_key, self.flag], [output_key, self.output], &call, cases)
    }

    /// Examples whose `input` and `out` hold `(text, int)` rows in the named columns.
    pub(crate) fn keyed_examples(
        self,
        input_columns: [&'static str; 2],
        output_columns: [&'static str; 2],
        call: &Call,
        cases: &[KeyedCase],
    ) -> Vec<Example> {
        let typed = |[key, count]: [&'static str; 2]| [(key, SqlType::Text), (count, SqlType::Int)];
        let (input_columns, output_columns) = (typed(input_columns), typed(output_columns));
        let examples = cases.iter().map(|&(name, input, out, holds)| {
            let input = ExampleTable::public(self.input, &input_columns, keyed_counts(input));
            let out = ExampleTable::public("out", &output_columns, keyed_counts(out));
            Example::new(name, vec![input], out, call.clone(), holds)
        });
        examples.collect()
    }

    fn flags(self, flags: &[i128]) -> ExampleTable {
        let rows = flags.iter().map(|flag| vec![CellValue::Int(*flag)]).collect();
        ExampleTable::public(self.input, &[(self.flag, SqlType::Int)], rows)
    }

    fn out(self, ty: SqlType, cells: impl Iterator<Item = CellValue>) -> ExampleTable {
        ExampleTable::public("out", &[(self.output, ty)], cells.map(|cell| vec![cell]).collect())
    }
}

pub(crate) fn filtered(call: Call) -> Call {
    call.with("filtered", Value::Flag(true))
}

fn keyed_counts(rows: &[(Option<&str>, i128)]) -> Vec<Vec<CellValue>> {
    let row = |&(key, count): &(Option<&str>, i128)| {
        vec![key.map_or(CellValue::Null, text), CellValue::Int(count)]
    };
    rows.iter().map(row).collect()
}
