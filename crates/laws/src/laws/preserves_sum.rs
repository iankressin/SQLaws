use sqlws_ir::{
    CellValue, ColumnName, IrError, Numeric, Probe, ScalarExpression, SqlType, TableName,
    TypeContext,
};

use crate::call::{Args, Call, Value};
use crate::counts::{Comparison, filtered, kept_groups};
use crate::example::{Example, ExampleTable, column, int_cell, int_table, select_where, text};
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::shared::logic::{eq, gt, int};
use crate::shared::options::by::{By, candidate_keys};
use crate::shared::options::filtered::Filtered;
use crate::shared::totals::{Compare, InputSide, Measure, Totals, summable_columns};
use crate::shared::world::{World, WorldError};
use crate::site::Site;

#[derive(Debug, Clone)]
pub(crate) struct PreservesSum {
    totals: Totals,
}

#[must_use]
pub fn preserves_sum(comparison: Comparison, input: ColumnName, output: ColumnName) -> Call {
    comparison
        .call::<PreservesSum>()
        .with("input_column", Value::Column(input))
        .with("output_column", Value::Column(output))
}

impl Law for PreservesSum {
    const DOC: LawDoc = LawDoc {
        name: "preserves_sum",
        meaning: "`COALESCE(SUM(input_table.input_column), 0) = COALESCE(SUM(output_column), 0)` where the input side sums the raw base table. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the equality holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `kept_groups = true`, which needs `by`, only the key groups that the output has are compared, so a group that `LIMIT` or `HAVING` drops does not break the law; an empty output passes. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone are summed; a condition that reads another table excuses nothing, and the query must read `input_table` once. Unqualified `input_table.input_column` resolves through `[session].search_path`; `input_schema.input_table.input_column` binds directly (double-quoted identifiers supported; 4-part catalog-qualified names exit `2`). Each summed column must be `int` or `numeric`, in any combination; an `int` total is compared as `numeric` against a `numeric` one.",
    };
    const PARAMS: Params = Params {
        positional: &[Param::Arrow(
            &Param::TableColumn {
                table: "input_table",
                schema: "input_schema",
                column: "input_column",
            },
            &Param::Column("output_column"),
        )],
        options: &[Param::KeyMap("by"), Param::Flag("filtered"), Param::Flag("kept_groups")],
        subject: SubjectFields::OUTPUT,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let input = args.table("input_table", "input_schema")?;
        let input_column = args.column("input_column")?;
        let output_column = args.column("output_column")?;
        let by = args.key_map("by")?;
        let filtered = args.flag("filtered")?;
        let kept_groups = args.flag("kept_groups")?;
        let rows = site.host.relation(&input)?;
        let input_measure =
            Measure::sum(&rows, input_column, not_summable(TypeContext::PreservesSumInputColumn))?;
        let output_measure = Measure::sum(
            site.subject,
            output_column,
            not_summable(TypeContext::PreservesSumOutputColumn),
        )?;
        let filter = Filtered::bind(&Self::name(), site, &rows, filtered)?;
        let by = By::bind(&Self::name(), &rows, site.subject, by, kept_groups)?;
        let input = InputSide { table: input, filter, measure: input_measure };
        let totals = Totals::bind(&rows, input, output_measure, by, Compare::Equal)?;
        Ok(Self { totals })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        self.totals.probes(site)
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        self.totals.holds(world)
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        let inputs = input_columns(site);
        let ungrouped = summable_columns(site.subject).into_iter().flat_map(|output| {
            inputs.iter().map(move |(table, input)| candidate(table, input, &output))
        });
        ungrouped.chain(keyed_candidates(site)).collect()
    }

    fn examples() -> Vec<Example> {
        let mut examples = vec![
            example("both_empty", &[], whole(&[]), true),
            example("empty_output_zero_input", &[Some(0)], whole(&[]), true),
            example("empty_output", &[Some(5)], whole(&[]), false),
            example("null_cells_are_skipped", &[Some(5), None], whole(&[Some(5), None]), true),
            example("all_null_reads_as_zero", &[None], whole(&[Some(0)]), true),
            example("duplicate_rows", &[Some(2), Some(2)], whole(&[Some(4)]), true),
            example("lost_row", &[Some(2), Some(2)], whole(&[Some(2)]), false),
        ];
        examples.extend(int_against_numeric());
        examples.extend(filtered_examples());
        examples.extend(by_customer_examples());
        examples.extend(by_two_keys_examples());
        examples.extend(by_numeric_key_examples().into_iter().flatten());
        examples.extend(by_filtered_examples());
        examples.extend(by_kept_groups_examples());
        examples
    }
}

fn not_summable(context: TypeContext) -> impl FnOnce(SqlType) -> LawError {
    move |actual| LawError::Ir(IrError::TypeMismatch { expected: SqlType::Int, actual, context })
}

fn input_columns(site: &Site<'_>) -> Vec<(TableName, ColumnName)> {
    let columns = site.relations().into_iter().flat_map(|(table, rows)| {
        summable_columns(&rows).into_iter().map(move |column| (table.clone(), column))
    });
    columns.collect()
}

fn candidate(table: &TableName, input: &ColumnName, output: &ColumnName) -> Call {
    PreservesSum::call()
        .with("input_table", Value::Table(table.name().clone()))
        .with("input_schema", Value::Schema(table.schema().clone()))
        .with("input_column", Value::Column(input.clone()))
        .with("output_column", Value::Column(output.clone()))
}

fn keyed_candidates(site: &Site<'_>) -> Vec<Call> {
    let Some(output) = summable_columns(site.subject).into_iter().next() else {
        return Vec::new();
    };
    site.relations()
        .into_iter()
        .flat_map(|(table, rows)| {
            let Some(input) = summable_columns(&rows).into_iter().next() else {
                return Vec::new();
            };
            candidate_keys(&rows, site.subject)
                .into_iter()
                .map(|keys| candidate(&table, &input, &output).with("by", Value::Pairs(keys)))
                .collect()
        })
        .collect()
}

fn int_against_numeric() -> Option<Example> {
    let half = CellValue::Numeric(Numeric::parse_output("1.5").ok()?);
    Some(example("int_against_numeric", &[Some(3)], vec![half.clone(), half], true))
}

fn filtered_examples() -> Vec<Example> {
    let filtered_sum = filtered(amount_call());
    let status_example = |name, orders: &[[Option<i128>; 2]], out: &[[Option<i128>; 1]]| {
        let tables = unkeyed_tables(orders, out);
        query_example(name, tables, status_is_one(), filtered_sum.clone(), true)
    };
    vec![
        status_example(
            "filtered_skips_null_and_false",
            &[[Some(1), Some(5)], [None, Some(7)], [Some(0), Some(9)]],
            &[[Some(5)]],
        ),
        status_example(
            "filtered_keeps_duplicates",
            &[[Some(1), Some(2)], [Some(1), Some(2)], [Some(0), Some(3)]],
            &[[Some(2)], [Some(2)]],
        ),
        status_example(
            "filtered_skips_null_amounts",
            &[[Some(1), None], [Some(1), Some(4)], [Some(0), Some(3)]],
            &[[None], [Some(4)]],
        ),
        status_example("filtered_empty_table", &[], &[]),
        query_example(
            "where_without_filtered",
            unkeyed_tables(&[[Some(1), Some(2)], [Some(0), Some(3)]], &[[Some(2)]]),
            status_is_one(),
            amount_call(),
            false,
        ),
        query_example(
            "filtered_on_the_summed_column",
            unkeyed_tables(
                &[[Some(1), Some(5)], [Some(1), Some(-2)], [Some(1), None]],
                &[[Some(5)]],
            ),
            gt(column("amount"), int(0)),
            filtered(amount_call()),
            true,
        ),
    ]
}

fn whole(totals: &[Option<i64>]) -> Vec<CellValue> {
    totals.iter().copied().map(whole_cell).collect()
}

fn whole_cell(total: Option<i64>) -> CellValue {
    total.map_or(CellValue::Null, |units| CellValue::Numeric(Numeric::from_i64(units)))
}

fn example(
    name: &'static str,
    amounts: &[Option<i128>],
    totals: Vec<CellValue>,
    holds: bool,
) -> Example {
    let amounts = amounts.iter().map(|amount| vec![int_cell(*amount)]);
    let orders = ExampleTable::public("orders", &[("amount", SqlType::Int)], amounts.collect());
    let totals = totals.into_iter().map(|total| vec![total]).collect();
    let out = ExampleTable::public("out", &[("total", SqlType::Numeric)], totals);
    Example::new(name, vec![orders], out, amount_to_total(), holds)
}

fn amount_to_total() -> Call {
    PreservesSum::call()
        .with("input_table", Value::table("orders"))
        .with("input_column", Value::column("amount"))
        .with("output_column", Value::column("total"))
}

struct KeyedSite {
    orders: &'static [(&'static str, SqlType)],
    out: &'static [(&'static str, SqlType)],
    by: &'static [(&'static str, &'static str)],
}

const BY_CUSTOMER: KeyedSite = KeyedSite {
    orders: &[("customer_id", SqlType::Text), ("amount", SqlType::Int)],
    out: &[("cust", SqlType::Text), ("total", SqlType::Numeric)],
    by: &[("customer_id", "cust")],
};

const BY_TWO_KEYS: KeyedSite = KeyedSite {
    orders: &[("a", SqlType::Int), ("b", SqlType::Text), ("amount", SqlType::Int)],
    out: &[("x", SqlType::Int), ("y", SqlType::Text), ("total", SqlType::Int)],
    by: &[("a", "x"), ("b", "y")],
};

const BY_NUMERIC_KEY: KeyedSite = KeyedSite {
    orders: &[("k", SqlType::Int), ("amount", SqlType::Int)],
    out: &[("k", SqlType::Numeric), ("total", SqlType::Int)],
    by: &[("k", "k")],
};

fn by_customer_examples() -> Vec<Example> {
    let (a, b) = (Some("a"), Some("b"));
    vec![
        customer_example("by_both_empty", &[], &[], true),
        customer_example(
            "by_matching_keys",
            &[(a, Some(2)), (a, Some(3)), (b, None)],
            &[(a, Some(5)), (b, Some(0))],
            true,
        ),
        customer_example(
            "by_null_key_matches",
            &[(None, Some(4)), (None, Some(1))],
            &[(None, Some(5))],
            true,
        ),
        customer_example("by_null_key_only_in_input", &[(None, Some(4))], &[], false),
        customer_example("by_null_key_only_in_output", &[], &[(None, Some(4))], false),
        customer_example("by_lost_key", &[(a, Some(5))], &[], false),
        customer_example("by_extra_key", &[], &[(a, Some(5))], false),
        customer_example("by_extra_zero_key", &[], &[(a, Some(0)), (b, None)], true),
    ]
}

fn customer_example(
    name: &'static str,
    orders: &[(Option<&str>, Option<i128>)],
    out: &[(Option<&str>, Option<i64>)],
    holds: bool,
) -> Example {
    let customer = |key: Option<&str>| key.map_or(CellValue::Null, text);
    let orders = orders.iter().map(|&(key, amount)| vec![customer(key), int_cell(amount)]);
    let out = out.iter().map(|&(key, total)| vec![customer(key), whole_cell(total)]);
    keyed_example(name, &BY_CUSTOMER, orders.collect(), out.collect(), holds)
}

fn by_two_keys_examples() -> Vec<Example> {
    let site = &BY_TWO_KEYS;
    let row = |key: Option<i128>, label: &str, amount: i128| {
        vec![int_cell(key), text(label), CellValue::Int(amount)]
    };
    let matching = || vec![row(Some(1), "u", 3), row(Some(1), "v", 4), row(None, "u", 2)];
    vec![
        keyed_example("by_two_keys_match", site, matching(), matching(), true),
        keyed_example(
            "by_two_keys_mismatch",
            site,
            vec![row(Some(1), "u", 3), row(Some(2), "v", 4)],
            vec![row(Some(1), "v", 3), row(Some(2), "u", 4)],
            false,
        ),
    ]
}

fn by_numeric_key_examples() -> Option<Vec<Example>> {
    let two_and_a_half = CellValue::Numeric(Numeric::parse_output("2.5").ok()?);
    let example = |name, out_key, holds| {
        let orders = vec![vec![CellValue::Int(2), CellValue::Int(5)]];
        let out = vec![vec![out_key, CellValue::Int(5)]];
        keyed_example(name, &BY_NUMERIC_KEY, orders, out, holds)
    };
    Some(vec![
        example("by_int_and_numeric_keys_match", CellValue::Numeric(Numeric::from_i64(2)), true),
        example("by_int_and_numeric_keys_differ", two_and_a_half, false),
    ])
}

fn by_filtered_examples() -> Vec<Example> {
    let per_customer =
        filtered(amount_call()).with("by", Value::pairs(&[("customer_id", "customer_id")]));
    let status_example = |name, orders: &[[Option<i128>; 3]], out: &[[Option<i128>; 2]]| {
        query_example(name, keyed_tables(orders, out), status_is_one(), per_customer.clone(), true)
    };
    let orders = [
        [Some(1), Some(1), Some(5)],
        [Some(1), None, Some(7)],
        [Some(2), Some(0), Some(9)],
        [None, Some(1), Some(3)],
    ];
    vec![
        status_example(
            "by_filtered_skips_null_and_false",
            &orders,
            &[[Some(1), Some(5)], [None, Some(3)]],
        ),
        status_example("by_filtered_empty", &[], &[]),
    ]
}

fn by_kept_groups_examples() -> Vec<Example> {
    let (a, b) = (Some("a"), Some("b"));
    let a_and_b = &[(a, Some(5)), (b, Some(3))][..];
    let null_and_a = &[(None, Some(4)), (a, Some(3))][..];
    let mut examples = vec![
        customer_example("by_kept_groups_both_empty", &[], &[], true),
        customer_example("by_kept_groups_empty_output", a_and_b, &[], true),
        customer_example("by_kept_groups_lost_key", a_and_b, &[(a, Some(5))], true),
        customer_example("by_kept_groups_null_key_matches", null_and_a, &[(None, Some(4))], true),
        customer_example("by_kept_groups_lost_null_key", null_and_a, &[(a, Some(3))], true),
        customer_example("by_kept_groups_wrong_null_total", null_and_a, &[(None, Some(3))], false),
        customer_example(
            "by_kept_groups_split_key_adds_up",
            a_and_b,
            &[(a, Some(2)), (a, Some(3))],
            true,
        ),
        customer_example("by_kept_groups_repeated_row", a_and_b, &[(a, Some(5)); 2], false),
        customer_example(
            "by_kept_groups_partly_lost_key",
            &[(a, Some(5)); 2],
            &[(a, Some(5))],
            false,
        ),
        customer_example(
            "by_kept_groups_all_null_reads_as_zero",
            &[(a, None), (b, Some(3))],
            &[(a, Some(0))],
            true,
        ),
        customer_example("by_kept_groups_null_total", &[(a, Some(5))], &[(a, None)], false),
        customer_example("by_kept_groups_extra_key", &[(a, Some(5))], &[(b, Some(5))], false),
        customer_example(
            "by_kept_groups_extra_zero_key",
            &[(a, Some(5))],
            &[(b, Some(0)), (None, None)],
            true,
        ),
    ];
    examples.push(query_example(
        "by_kept_groups_filtered",
        keyed_tables(
            &[[Some(1), Some(1), Some(5)], [Some(1), Some(0), Some(7)]],
            &[[Some(1), Some(5)]],
        ),
        status_is_one(),
        filtered(amount_call()).with("by", Value::pairs(&[("customer_id", "customer_id")])),
        true,
    ));
    let keep = |example: Example| Example { call: kept_groups(example.call), ..example };
    examples.into_iter().map(keep).collect()
}

fn keyed_example(
    name: &'static str,
    site: &KeyedSite,
    orders: Vec<Vec<CellValue>>,
    out: Vec<Vec<CellValue>>,
    holds: bool,
) -> Example {
    let orders = ExampleTable::public("orders", site.orders, orders);
    let out = ExampleTable::public("out", site.out, out);
    let call = amount_to_total().with("by", Value::pairs(site.by));
    Example::new(name, vec![orders], out, call, holds)
}

fn amount_call() -> Call {
    amount_to_total().with("output_column", Value::column("amount"))
}

fn status_is_one() -> ScalarExpression {
    eq(column("status"), int(1))
}

fn unkeyed_tables(orders: &[[Option<i128>; 2]], out: &[[Option<i128>; 1]]) -> [ExampleTable; 2] {
    [int_table("orders", ["status", "amount"], orders), int_table("out", ["amount"], out)]
}

fn keyed_tables(orders: &[[Option<i128>; 3]], out: &[[Option<i128>; 2]]) -> [ExampleTable; 2] {
    [
        int_table("orders", ["customer_id", "status", "amount"], orders),
        int_table("out", ["customer_id", "amount"], out),
    ]
}

fn query_example(
    name: &'static str,
    [orders, out]: [ExampleTable; 2],
    condition: ScalarExpression,
    call: Call,
    holds: bool,
) -> Example {
    let selected: Vec<&str> = out.columns.iter().map(|column| column.name.as_str()).collect();
    let query = select_where("orders", "o", &selected, condition);
    Example::new(name, vec![orders], out, call, holds).with_query(query)
}
