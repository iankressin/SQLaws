use std::iter;
use std::marker::PhantomData;

use sqlws_ir::{CellValue, ColumnName, LawName, Numeric, Probe, SqlType, TableName};

use crate::call::{Args, Call, Input, Value};
use crate::example::{Example, ExampleTable, column, int_cell, int_table, select_where, text};
use crate::host::TableRef;
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Form, Param, Params, SubjectFields};
use crate::relation::Relation;
use crate::shared::logic::{eq, int};
use crate::shared::options::by::{By, candidate_keys};
use crate::shared::totals::{
    Compare, InputRows, Measure, Options, Sides, Totals, summable_columns,
};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

pub(crate) trait CountKind {
    const DOC: LawDoc;
    const COMPARE: Compare;
    fn examples() -> Vec<Example>;
}

#[derive(Debug)]
pub struct Comparison {
    pub input: TableRef,
    /// Inputs whose totals the law adds to the total of `input`. An axiom takes none.
    pub more_inputs: Vec<Input>,
    pub subject: Option<TableRef>,
    pub by: Vec<(ColumnName, ColumnName)>,
    pub filtered: bool,
}

impl Comparison {
    pub(crate) fn call<L: Law>(self) -> Call {
        let mut call =
            L::call_on(self.subject).with_table("input_table", "input_schema", self.input);
        if !self.more_inputs.is_empty() {
            call = call.with("more_inputs", Value::Inputs(self.more_inputs));
        }
        if !self.by.is_empty() {
            call = call.with("by", Value::Pairs(self.by));
        }
        if self.filtered {
            call = call.with("filtered", Value::Flag(true));
        }
        call
    }

    pub(crate) fn count<K: CountKind>(self, output: Option<ColumnName>) -> Call {
        let call = self.call::<Count<K>>();
        match output {
            Some(column) => call.with("output_column", Value::Column(column)),
            None => call,
        }
    }
}

/// A law comparing the output's row count, or the sum of one output column, with the row counts of
/// the input tables added together.
#[derive(Debug, Clone)]
pub(crate) struct Count<K> {
    totals: Totals,
    kind: PhantomData<K>,
}

impl<K: CountKind> Law for Count<K> {
    const DOC: LawDoc = K::DOC;
    const PARAMS: Params = Params {
        positional: &[Param::OptionalArrow(
            &Param::Inputs {
                first: &Param::Table { table: "input_table", schema: "input_schema" },
                rest: "more_inputs",
            },
            &Param::Column("output_column"),
        )],
        options: &[Param::KeyMap("by"), Param::Flag("filtered")],
        subject: SubjectFields::OUTPUT,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let table = args.table("input_table", "input_schema")?;
        let more_tables = args.tables("more_inputs")?;
        let output_column = args.optional_column("output_column")?;
        let options = Options { by: args.key_map("by")?, filtered: args.flag("filtered")? };
        let counted = |reference: TableRef| {
            let rows = site.host.relation(&reference)?;
            Ok::<_, LawError>(InputRows { reference, rows, measure: Measure::Rows })
        };
        let sides = Sides {
            input: counted(table)?,
            more_inputs: more_tables.into_iter().map(counted).collect::<Result<_, _>>()?,
            output: Self::output_measure(site, output_column)?,
        };
        let totals = Totals::bind(&Self::name(), site, sides, &options, K::COMPARE)?;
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
        let tables = site.tables();
        let unkeyed = tables.iter().flat_map(|table| {
            let sums = outputs.iter().map(move |output| {
                Self::candidate(table).with("output_column", Value::Column(output.clone()))
            });
            iter::once(Self::candidate(table)).chain(sums)
        });
        let mut calls: Vec<Call> =
            unkeyed.chain(Self::keyed_candidates(site, outputs.first())).collect();
        calls.extend(two_table_candidates(site, |table, _| Some((Self::candidate(table), None))));
        calls.extend(outputs.first().into_iter().flat_map(|output| {
            let summing = |table: &_| {
                Self::candidate(table).with("output_column", Value::Column(output.clone()))
            };
            two_table_candidates(site, |table, _| Some((summing(table), None)))
        }));
        calls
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

/// Calls that add the first two tables `measured` accepts, whole and by each key they share. An
/// axiom takes one input, so it has none.
pub(crate) fn two_table_candidates(
    site: &Site<'_>,
    measured: impl Fn(&TableName, &Relation<'_>) -> Option<(Call, Option<ColumnName>)>,
) -> Vec<Call> {
    let mut inputs = site.relations().into_iter().filter_map(|(table, rows)| {
        let (call, column) = measured(&table, &rows)?;
        Some((rows, call, Input { table: TableRef::of(&table), column }))
    });
    let (Form::Law, Some((first, call, _)), Some((second, _, added))) =
        (site.form, inputs.next(), inputs.next())
    else {
        return Vec::new();
    };
    let call = call.with("more_inputs", Value::Inputs(vec![added]));
    let mut keys = candidate_keys(&first, site.subject);
    keys.retain(|keys| By::bind(call.law(), &second, site.subject, keys.clone()).is_ok());
    let keyed = keys.into_iter().map(|keys| call.clone().with("by", Value::Pairs(keys)));
    iter::once(call.clone()).chain(keyed).collect()
}

pub(crate) type TableCase = (&'static str, &'static [i128], &'static [Option<i128>], bool);

/// The rows of the input, of [`ARCHIVE`] and of the output.
pub(crate) type TwoTableCase =
    (&'static str, &'static [i128], &'static [i128], &'static [Option<i128>], bool);

pub(crate) type QueryCase =
    (&'static str, &'static [[Option<i128>; 2]], &'static [Option<i128>], bool);

pub(crate) type NumericCase = (&'static str, &'static [i128], bool);

pub(crate) type KeyedRows = &'static [(Option<&'static str>, i128)];

pub(crate) type KeyedCase = (&'static str, KeyedRows, KeyedRows, bool);

const ARCHIVE: &str = "archive";

pub(crate) const BTC: Option<&str> = Some("btc");
pub(crate) const ETH: Option<&str> = Some("eth");
pub(crate) const SOL: Option<&str> = Some("sol");

pub(crate) const BY_FILTERED: QueryCase = (
    "by_filtered_skips_null_and_false",
    &[[Some(1), Some(1)], [Some(1), None], [Some(2), Some(0)], [None, Some(1)]],
    &[Some(1), None],
    true,
);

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
            Example::new(name, vec![self.flags(self.input, flags)], out, call.clone(), holds)
        });
        examples.collect()
    }

    pub(crate) fn numeric_examples(
        self,
        count: &str,
        cases: &[NumericCase],
    ) -> Option<Vec<Example>> {
        let count = CellValue::Numeric(Numeric::parse_output(count).ok()?);
        let examples = cases.iter().map(|&(name, flags, holds)| {
            let out = self.out(SqlType::Numeric, iter::repeat_n(count.clone(), 2));
            Example::new(name, vec![self.flags(self.input, flags)], out, self.summing(), holds)
        });
        Some(examples.collect())
    }

    pub(crate) fn query_examples(
        self,
        key: &'static str,
        call: &Call,
        cases: &[QueryCase],
    ) -> Vec<Example> {
        let query = select_where(self.input, "t", &[key], eq(column(self.flag), int(1)));
        let examples = cases.iter().map(|&(name, rows, keys, holds)| {
            let input = int_table(self.input, [key, self.flag], rows);
            let keys = keys.iter().map(|&key| vec![int_cell(key)]).collect();
            let out = ExampleTable::public("out", &[(key, SqlType::Int)], keys);
            Example::new(name, vec![input], out, call.clone(), holds).with_query(query.clone())
        });
        examples.collect()
    }

    pub(crate) fn by_filtered_examples(
        self,
        key: &'static str,
        cases: &[QueryCase],
    ) -> Vec<Example> {
        let call = filtered(self.counting()).with("by", Value::pairs(&[(key, key)]));
        self.query_examples(key, &call, cases)
    }

    pub(crate) fn by_sum_examples(
        self,
        (input_key, output_key): (&'static str, &'static str),
        cases: &[KeyedCase],
    ) -> Vec<Example> {
        let call = self.summing().with("by", Value::pairs(&[(input_key, output_key)]));
        self.keyed_examples([input_key, self.flag], [output_key, self.output], &call, cases)
    }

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

    pub(crate) fn two_table_examples(self, call: &Call, cases: &[TwoTableCase]) -> Vec<Example> {
        let examples = cases.iter().map(|&(name, flags, archived, counts, holds)| {
            let tables = vec![self.flags(self.input, flags), self.flags(ARCHIVE, archived)];
            let out = self.out(SqlType::Int, counts.iter().copied().map(int_cell));
            Example::new(name, tables, out, plus_archive(call.clone()), holds)
        });
        examples.collect()
    }

    fn flags(self, table: &str, flags: &[i128]) -> ExampleTable {
        let rows = flags.iter().map(|flag| vec![CellValue::Int(*flag)]).collect();
        ExampleTable::public(table, &[(self.flag, SqlType::Int)], rows)
    }

    fn out(self, ty: SqlType, cells: impl Iterator<Item = CellValue>) -> ExampleTable {
        ExampleTable::public("out", &[(self.output, ty)], cells.map(|cell| vec![cell]).collect())
    }
}

pub(crate) fn filtered(call: Call) -> Call {
    call.with("filtered", Value::Flag(true))
}

fn plus_archive(call: Call) -> Call {
    let archive = Input { table: TableRef::of(&TableName::public(ARCHIVE)), column: None };
    call.with("more_inputs", Value::Inputs(vec![archive]))
}

fn keyed_counts(rows: &[(Option<&str>, i128)]) -> Vec<Vec<CellValue>> {
    rows.iter()
        .map(|&(key, count)| vec![key.map_or(CellValue::Null, text), CellValue::Int(count)])
        .collect()
}
