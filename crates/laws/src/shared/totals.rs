use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{
    AggFunc, AggOp, ColumnName, IrError, JoinKind, Message, Piece, Probe, RelationName,
    ScalarExpression, SqlType, TableInstance, TableName,
};

use crate::host::{HostError, TableRef};
use crate::law::LawError;
use crate::relation::Relation;
use crate::shared::logic::{
    TwoValued, all, always, any, gt, int, is_not_null, is_null, is_true, lt, neq,
};
use crate::shared::options::by::{By, KeyCell, row_keys};
use crate::shared::options::filtered::Filtered;
use crate::shared::world::{Total, World, WorldError, count, sum, summands};
use crate::site::Site;

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Measure {
    Sum(ColumnName),
    Rows,
}

impl Measure {
    pub(crate) fn sum(
        rows: &Relation<'_>,
        column: ColumnName,
        not_summable: impl FnOnce(SqlType) -> LawError,
    ) -> Result<Self, LawError> {
        let actual = rows.column_type(&column)?;
        if summable(actual) {
            return Ok(Self::Sum(column));
        }
        Err(not_summable(actual))
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Compare {
    Equal,
    OutputAtMost,
    OutputAtLeast,
}

impl Compare {
    fn holds(self, input: Total, output: Total) -> Result<bool, WorldError> {
        let ordering = output.compare(input)?;
        Ok(match self {
            Self::Equal => ordering == Ordering::Equal,
            Self::OutputAtMost => ordering != Ordering::Greater,
            Self::OutputAtLeast => ordering != Ordering::Less,
        })
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct InputSide {
    pub(crate) table: TableRef,
    pub(crate) filter: Filtered,
    pub(crate) measure: Measure,
}

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Totals {
    input: InputSide,
    input_table: TableName,
    output_measure: Measure,
    by: By,
    compare: Compare,
}

type KeyedTotals = BTreeMap<Vec<KeyCell>, Total>;

impl Totals {
    pub(crate) fn bind(
        site: &Site<'_>,
        input: InputSide,
        output: Measure,
        by: By,
        compare: Compare,
    ) -> Result<Self, LawError> {
        let rows = site.host.relation(&input.table)?;
        let input_table = resolved_table(&rows, &input.table)?;
        Ok(Self { input, input_table, output_measure: output, by, compare })
    }

    pub(crate) fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        if !self.by.is_empty() {
            return self.keyed_probes(site);
        }
        let total = ColumnName::new("total");
        let (input_name, output_name) = (ColumnName::new("input"), ColumnName::new("output"));
        let (input_alias, output_alias) = (RelationName::new("input"), RelationName::new("output"));
        let host_relation = self.input.filter.apply(site.host.relation(&self.input.table)?)?;
        let input_op = aggregate(&host_relation, &self.input.measure)?;
        let output_op = aggregate(site.subject, &self.output_measure)?;
        // An ungrouped aggregate returns one row even over no rows, so the join ON TRUE yields
        // one row.
        let input =
            host_relation.group(&[], vec![(input_op, total.clone())])?.rename(&input_alias)?;
        let output = site
            .subject
            .clone()
            .group(&[], vec![(output_op, total.clone())])?
            .rename(&output_alias)?;
        let (i, o) = (input.col(&total)?, output.col(&total)?);
        let rows = input
            .join(JoinKind::Inner, output, always())?
            .filter(breaks(self.compare, i.clone(), o.clone()))?
            .project(vec![(i, input_name.clone()), (o, output_name.clone())])?;
        let says = self.sentence(input_name, output_name);
        Ok(vec![Probe { rows: rows.into_plan(), says }])
    }

    pub(crate) fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        let input_rows = self.input.filter.keep(world.table(&self.input_table)?)?;
        if !self.by.is_empty() {
            return self.keyed_holds(&input_rows, world.subject());
        }
        let input = measured(&input_rows, &self.input.measure)?;
        let output = measured(world.subject(), &self.output_measure)?;
        self.compare.holds(input, output)
    }

    fn keyed_probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let (input_alias, output_alias) = (RelationName::new("input"), RelationName::new("output"));
        let host_relation = self.input.filter.apply(site.host.relation(&self.input.table)?)?;
        let input_keys = Keys { columns: self.by.input_columns(), slots: self.by.slots() };
        let output_keys = Keys { columns: self.by.output_columns(), slots: self.by.slots() };
        let input = grouped_side(host_relation.clone(), &input_keys, &self.input.measure)?
            .rename(&input_alias)?;
        let output = grouped_side(site.subject.clone(), &output_keys, &self.output_measure)?
            .rename(&output_alias)?;
        let marked = marked_keys(host_relation, &input_keys)?.rename(&input_alias)?;
        let lost = self.lost_totals(input, output.clone())?;
        let extra = self.extra_totals(output, marked)?;
        let says = self.sentence(ColumnName::new("input"), ColumnName::new("output"));
        Ok(vec![
            Probe { rows: lost.into_plan(), says: says.clone() },
            Probe { rows: extra.into_plan(), says },
        ])
    }

    fn lost_totals<'c>(
        &self,
        input: Relation<'c>,
        output: Relation<'c>,
    ) -> Result<Relation<'c>, IrError> {
        let total = ColumnName::new("total");
        let (i, o) = (input.col(&total)?, output.col(&total)?);
        let on = self.by.same_slots(&input, &output)?;
        let mut items = self.slot_items(&input)?;
        items.extend([
            (i.clone(), ColumnName::new("input")),
            (o.clone(), ColumnName::new("output")),
        ]);
        input.join(JoinKind::Left, output, on)?.filter(breaks(self.compare, i, o))?.project(items)
    }

    // SQL LEFT JOIN pads `hit` with NULL when no input row shares the output key, so the probe
    // finds output keys that the input never produced.
    fn extra_totals<'c>(
        &self,
        output: Relation<'c>,
        marked: Relation<'c>,
    ) -> Result<Relation<'c>, IrError> {
        let o = output.col(&ColumnName::new("total"))?;
        let hit = marked.col(&ColumnName::new("hit"))?;
        let on = self.by.same_slots(&output, &marked)?;
        let mut items = self.slot_items(&output)?;
        items.extend([(int(0), ColumnName::new("input")), (o.clone(), ColumnName::new("output"))]);
        output
            .join(JoinKind::Left, marked, on)?
            .filter(all([is_null(hit), breaks_zero(self.compare, o)]))?
            .project(items)
    }

    fn slot_items(
        &self,
        rows: &Relation<'_>,
    ) -> Result<Vec<(ScalarExpression, ColumnName)>, IrError> {
        self.by.slots().into_iter().map(|slot| Ok((rows.col(&slot)?, slot))).collect()
    }

    fn keyed_holds(
        &self,
        input_rows: &TableInstance,
        output_rows: &TableInstance,
    ) -> Result<bool, WorldError> {
        let input = keyed_totals(input_rows, &self.by.input_columns(), &self.input.measure)?;
        let output = keyed_totals(output_rows, &self.by.output_columns(), &self.output_measure)?;
        let keys: BTreeSet<&Vec<KeyCell>> = input.keys().chain(output.keys()).collect();
        for key in keys {
            let input_total = input.get(key).copied().unwrap_or(Total::ZERO);
            let output_total = output.get(key).copied().unwrap_or(Total::ZERO);
            if !self.compare.holds(input_total, output_total)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn sentence(&self, input: ColumnName, output: ColumnName) -> Message {
        let output_text = measure_text(&self.output_measure, None);
        let mut input_text = measure_text(&self.input.measure, Some(&self.input_table));
        if self.input.filter.keeps_any() {
            input_text.push_str(" (filtered)");
        }
        let mut pieces = self.key_pieces();
        let lead = if pieces.is_empty() { "" } else { ": " };
        pieces.extend([
            Piece::Text(format!("{lead}{output_text} = ")),
            Piece::Count(output),
            Piece::Text(format!(", {input_text} = ")),
            Piece::Count(input),
        ]);
        Message(pieces)
    }

    fn key_pieces(&self) -> Vec<Piece> {
        let named_slots = self.by.output_columns().into_iter().zip(self.by.slots());
        let mut pieces = Vec::new();
        for (position, (column, slot)) in named_slots.enumerate() {
            let lead = if position == 0 { "key " } else { ", " };
            pieces.push(Piece::Text(format!("{lead}{column} = ")));
            pieces.push(Piece::Value(slot));
        }
        pieces
    }
}

struct Keys {
    columns: Vec<ColumnName>,
    slots: Vec<ColumnName>,
}

fn key_items(
    rows: &Relation<'_>,
    keys: &Keys,
) -> Result<Vec<(ScalarExpression, ColumnName)>, IrError> {
    keys.columns
        .iter()
        .zip(&keys.slots)
        .map(|(column, slot)| Ok((rows.col(column)?, slot.clone())))
        .collect()
}

// SQL GROUP BY puts every NULL key in one group and emits no group for a key with no rows.
fn grouped_side<'c>(
    rows: Relation<'c>,
    keys: &Keys,
    measure: &Measure,
) -> Result<Relation<'c>, IrError> {
    let op = aggregate(&rows, measure)?;
    let total_agg = rows.fresh_name("total");
    let grouped = rows.group(&keys.columns, vec![(op, total_agg.clone())])?;
    let mut items = key_items(&grouped, keys)?;
    items.push((grouped.col(&total_agg)?, ColumnName::new("total")));
    grouped.project(items)
}

fn marked_keys<'c>(rows: Relation<'c>, keys: &Keys) -> Result<Relation<'c>, IrError> {
    let mut items = key_items(&rows, keys)?;
    items.push((always().into_expression(), ColumnName::new("hit")));
    rows.project(items)
}

fn resolved_table(rows: &Relation<'_>, input: &TableRef) -> Result<TableName, HostError> {
    rows.table().cloned().ok_or_else(|| HostError::UnknownTable(input.clone()))
}

pub(crate) const fn summable(ty: SqlType) -> bool {
    match ty {
        SqlType::Int | SqlType::Numeric => true,
        SqlType::Bool
        | SqlType::Text
        | SqlType::Date
        | SqlType::Timestamp
        | SqlType::TimestampTz
        | SqlType::Opaque => false,
    }
}

fn aggregate(rows: &Relation<'_>, measure: &Measure) -> Result<AggOp, IrError> {
    match measure {
        Measure::Sum(column) => Ok(AggOp::of(AggFunc::Sum, rows.col_ref(column)?)),
        Measure::Rows => Ok(AggOp::count_star()),
    }
}

fn keyed_totals(
    rows: &TableInstance,
    keys: &[ColumnName],
    measure: &Measure,
) -> Result<KeyedTotals, WorldError> {
    let mut totals = KeyedTotals::new();
    for (key, addend) in row_keys(rows, keys)?.into_iter().zip(addends(rows, measure)?) {
        let total = totals.entry(key).or_insert(Total::ZERO);
        if let Some(addend) = addend {
            *total = total.plus(addend)?;
        }
    }
    Ok(totals)
}

fn addends(rows: &TableInstance, measure: &Measure) -> Result<Vec<Option<Total>>, WorldError> {
    match measure {
        Measure::Sum(column) => summands(rows, column),
        Measure::Rows => Ok(vec![Some(Total::ONE); rows.rows.len()]),
    }
}

fn measured(rows: &TableInstance, measure: &Measure) -> Result<Total, WorldError> {
    match measure {
        Measure::Sum(column) => sum(rows, column),
        Measure::Rows => count(rows),
    }
}

fn measure_text(measure: &Measure, table: Option<&TableName>) -> String {
    match (measure, table) {
        (Measure::Sum(column), None) => format!("SUM({column})"),
        (Measure::Sum(column), Some(table)) => format!("SUM({table}.{column})"),
        (Measure::Rows, None) => "COUNT(*)".to_owned(),
        (Measure::Rows, Some(table)) => format!("COUNT(*) FROM {table}"),
    }
}

// SQL SUM over zero non-NULL rows returns NULL, and the law reads a NULL total as 0.
fn breaks(compare: Compare, i: ScalarExpression, o: ScalarExpression) -> TwoValued {
    let (null_input, null_output, both_present) = match compare {
        Compare::Equal => {
            (neq(o.clone(), int(0)), neq(i.clone(), int(0)), neq(i.clone(), o.clone()))
        }
        Compare::OutputAtMost => {
            (gt(o.clone(), int(0)), lt(i.clone(), int(0)), gt(o.clone(), i.clone()))
        }
        Compare::OutputAtLeast => {
            (lt(o.clone(), int(0)), gt(i.clone(), int(0)), lt(o.clone(), i.clone()))
        }
    };
    any([
        all([is_null(i.clone()), is_true(null_input)]),
        all([is_null(o.clone()), is_true(null_output)]),
        all([is_not_null(i), is_not_null(o), is_true(both_present)]),
    ])
}

// SQL SUM over zero non-NULL rows returns NULL, so a NULL output total stands for 0 when the input
// has no rows for the key.
fn breaks_zero(compare: Compare, o: ScalarExpression) -> TwoValued {
    match compare {
        Compare::Equal => is_true(neq(o, int(0))),
        Compare::OutputAtMost => is_true(gt(o, int(0))),
        Compare::OutputAtLeast => is_true(lt(o, int(0))),
    }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::validate_plan;
    use sqlws_ir::{BinaryOp, Catalog, LawName, ProjectionItem, RelationalExpression};

    use super::*;
    use crate::host::Host;
    use crate::params::Form;
    use crate::testing::PublicHost;
    use crate::testing::fixtures::{schema_catalog, table_instance, table_relation};
    use crate::testing::plans::{binary, column, filter, project, qualified, scan};

    type KeyPairs<'k> = &'k [(&'k str, &'k str)];
    type Holds<'a> = &'a [(&'a str, &'a str, bool)];

    const HASH: KeyPairs<'static> = &[("block_hash", "hash")];
    const HASH_SAYS: KeyPairs<'static> = &[("key hash = ", "k0")];
    const HASH_ROWS: (&str, &str) = ("block_hash", "hash tx_count");
    const FROM_T: &str = ", COUNT(*) FROM public.t = ";
    const FROM_T_FILTERED: &str = ", COUNT(*) FROM public.t (filtered) = ";

    fn catalog() -> Catalog {
        schema_catalog(&[
            "t: block_hash text, a int, b int, id_int int, n int",
            "u: a int",
            "blocks: hash text, x int, y int, tx_count int, id_num numeric, n int",
            "c: total int, input int, output int, hit int, k0 int",
        ])
    }

    #[derive(Clone)]
    struct Spec<'k> {
        subject: RelationalExpression,
        table: &'static str,
        keys: KeyPairs<'k>,
        measures: (Measure, Measure),
        compare: Compare,
    }

    fn summed(column: &str) -> Measure {
        Measure::Sum(ColumnName::new(column))
    }

    fn sums(column: &str) -> (Measure, Measure) {
        (summed(column), summed(column))
    }

    fn counts() -> (Measure, Measure) {
        (Measure::Rows, Measure::Rows)
    }

    fn ungrouped(output: Measure, compare: Compare) -> Spec<'static> {
        let measures = (Measure::Rows, output);
        Spec { subject: scan("u", None), table: "t", keys: &[], measures, compare }
    }

    fn by_hash(compare: Compare) -> Spec<'static> {
        let measures = (Measure::Rows, summed("tx_count"));
        Spec { subject: scan("blocks", None), table: "t", keys: HASH, measures, compare }
    }

    /// Binds `filtered = true`, which keeps nothing unless the subject filters the input table.
    fn bind(spec: Spec<'_>) -> (Totals, Vec<Probe>) {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = Relation::from_plan(&catalog, spec.subject).unwrap();
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let table = TableRef { schema: None, name: RelationName::new(spec.table) };
        let rows = host.relation(&table).unwrap();
        let law = LawName::new("preserves_count");
        let filter = Filtered::bind(&law, &site, &rows, true).unwrap();
        let pairs = spec.keys.iter().map(|(i, o)| (ColumnName::new(*i), ColumnName::new(*o)));
        let by = By::bind(&law, &rows, &subject, pairs.collect()).unwrap();
        let input = InputSide { table, filter, measure: spec.measures.0 };
        let totals = Totals::bind(&site, input, spec.measures.1, by, spec.compare).unwrap();
        let probes = totals.probes(&site).unwrap();
        assert_eq!(probes.len(), if spec.keys.is_empty() { 1 } else { 2 });
        for probe in &probes {
            assert!(validate_plan(&catalog, &probe.rows).is_ok(), "{probe:?}");
        }
        (totals, probes)
    }

    fn holds(totals: &Totals, columns: (&str, &str), input: &str, output: &str) -> bool {
        let tables = BTreeMap::from([(TableName::public("t"), table_instance(columns.0, input))]);
        let subject = table_instance(columns.1, output);
        totals.holds(&World::new(&subject, &tables)).unwrap()
    }

    fn assert_holds(totals: &Totals, columns: (&str, &str), cases: Holds<'_>) {
        for (input, output, expected) in cases {
            assert_eq!(holds(totals, columns, input, output), *expected, "{input:?} -> {output:?}");
        }
    }

    fn says(keys: KeyPairs<'_>, output_text: &str, input_text: &str) -> Message {
        let mut pieces = Vec::new();
        for (text, slot) in keys {
            pieces.extend([Piece::Text((*text).to_owned()), Piece::Value(ColumnName::new(*slot))]);
        }
        pieces.extend([
            Piece::Text(output_text.to_owned()),
            Piece::Count(ColumnName::new("output")),
            Piece::Text(input_text.to_owned()),
            Piece::Count(ColumnName::new("input")),
        ]);
        Message(pieces)
    }

    fn output_names(probe: &Probe) -> Vec<String> {
        let schema = validate_plan(&catalog(), &probe.rows).unwrap();
        schema.columns.into_iter().map(|column| column.name.as_str().to_owned()).collect()
    }

    fn joined(probe: &Probe) -> (&ScalarExpression, &RelationalExpression, &[ProjectionItem]) {
        let RelationalExpression::Project { input, items } = &probe.rows else {
            panic!("probe is not a projection: {probe:?}");
        };
        let RelationalExpression::Filter { input, predicate } = input.as_ref() else {
            panic!("probe projects no filter: {probe:?}");
        };
        (predicate, input.as_ref(), items)
    }

    fn renamed(plan: &RelationalExpression) -> &RelationName {
        let RelationalExpression::Rename { alias, .. } = plan else {
            panic!("plan is not renamed: {plan:?}");
        };
        alias
    }

    #[test]
    fn ungrouped_totals_compare_the_input_count_with_the_output_measure() {
        let cases = [
            (Measure::Rows, Compare::Equal, "COUNT(*) = ", "1, 1", "NULL, 7", true),
            (Measure::Rows, Compare::Equal, "COUNT(*) = ", "1, 1", "1", false),
            (Measure::Rows, Compare::Equal, "COUNT(*) = ", "", "", true),
            (Measure::Rows, Compare::Equal, "COUNT(*) = ", "", "NULL", false),
            (Measure::Rows, Compare::OutputAtMost, "COUNT(*) = ", "", "", true),
            (Measure::Rows, Compare::OutputAtMost, "COUNT(*) = ", "1, 1", "7", true),
            (Measure::Rows, Compare::OutputAtMost, "COUNT(*) = ", "1, 1", "", true),
            (Measure::Rows, Compare::OutputAtMost, "COUNT(*) = ", "1, 1", "NULL, 7", true),
            (Measure::Rows, Compare::OutputAtMost, "COUNT(*) = ", "1", "7, 7", false),
            (Measure::Rows, Compare::OutputAtMost, "COUNT(*) = ", "", "NULL", false),
            (summed("a"), Compare::OutputAtMost, "SUM(a) = ", "", "NULL", true),
            (summed("a"), Compare::OutputAtMost, "SUM(a) = ", "1", "-3", true),
            (summed("a"), Compare::OutputAtMost, "SUM(a) = ", "", "-2", true),
            (summed("a"), Compare::OutputAtMost, "SUM(a) = ", "1", "2", false),
            (Measure::Rows, Compare::OutputAtLeast, "COUNT(*) = ", "", "", true),
            (Measure::Rows, Compare::OutputAtLeast, "COUNT(*) = ", "1", "7, 7", true),
            (Measure::Rows, Compare::OutputAtLeast, "COUNT(*) = ", "", "NULL", true),
            (Measure::Rows, Compare::OutputAtLeast, "COUNT(*) = ", "1, 1", "7", false),
            (Measure::Rows, Compare::OutputAtLeast, "COUNT(*) = ", "1", "", false),
            (summed("a"), Compare::OutputAtLeast, "SUM(a) = ", "", "NULL", true),
            (summed("a"), Compare::OutputAtLeast, "SUM(a) = ", "1", "NULL", false),
            (summed("a"), Compare::OutputAtLeast, "SUM(a) = ", "", "-1", false),
            (summed("a"), Compare::OutputAtLeast, "SUM(a) = ", "1", "3, NULL", true),
        ];

        for (output, compare, output_text, input_rows, output_rows, expected) in cases {
            let case = format!("{output:?} {compare:?}: {input_rows:?} -> {output_rows:?}");
            let (totals, probes) = bind(ungrouped(output, compare));
            assert_eq!(probes[0].says, says(&[], output_text, FROM_T), "{case}");
            assert_eq!(holds(&totals, ("a", "a"), input_rows, output_rows), expected, "{case}");
        }
    }

    #[test]
    fn keyed_totals_produce_two_valid_probes_and_keyed_sentence() {
        let pair = &[("a", "x"), ("b", "y")];
        let pair_says = &[("key x = ", "k0"), (", y = ", "k1")];
        let cases: [(KeyPairs<'_>, &[&str], KeyPairs<'_>); 2] = [
            (HASH, &["k0", "input", "output"], HASH_SAYS),
            (pair, &["k0", "k1", "input", "output"], pair_says),
        ];

        for (keys, columns, key_says) in cases {
            for probe in bind(Spec { keys, ..by_hash(Compare::Equal) }).1 {
                assert_eq!(output_names(&probe), columns);
                assert_eq!(probe.says, says(key_says, ": SUM(tx_count) = ", FROM_T));
            }
        }
    }

    #[test]
    fn keyed_totals_match_null_keys_and_break_on_lost_or_extra_keys() {
        let cases = [
            (Compare::Equal, "NULL, NULL", "NULL 1, NULL 1", true),
            (Compare::Equal, "", "", true),
            (Compare::Equal, "NULL, s0", "s0 1", false),
            (Compare::Equal, "s0", "s0 1, NULL 1", false),
            (Compare::Equal, "s0, s0", "s0 2, s1 0, s2 NULL", true),
            (Compare::Equal, "s0, s0", "s0 1", false),
            (Compare::Equal, "", "s1 1", false),
            (Compare::Equal, "", "s1 0", true),
            (Compare::OutputAtMost, "s0, s0", "", true),
            (Compare::OutputAtMost, "s0, s0", "s0 1", true),
            (Compare::OutputAtMost, "", "s1 0", true),
            (Compare::OutputAtMost, "", "s1 NULL", true),
            (Compare::OutputAtMost, "", "s1 -2", true),
            (Compare::OutputAtMost, "", "s1 1", false),
            (Compare::OutputAtMost, "NULL", "", true),
            (Compare::OutputAtMost, "", "NULL 1", false),
            (Compare::OutputAtLeast, "s0", "s0 3, s1 1", true),
            (Compare::OutputAtLeast, "s0", "", false),
            (Compare::OutputAtLeast, "s0", "s0 NULL", false),
            (Compare::OutputAtLeast, "", "s1 -1", false),
            (Compare::OutputAtLeast, "", "NULL 1", true),
            (Compare::OutputAtLeast, "NULL", "", false),
        ];

        for (compare, input, output, expected) in cases {
            let (totals, _) = bind(by_hash(compare));
            let case = format!("{compare:?}: {input:?} -> {output:?}");
            assert_eq!(holds(&totals, HASH_ROWS, input, output), expected, "{case}");
        }
    }

    #[test]
    fn keyed_probes_join_null_keys_and_catch_extra_output_keys() {
        let cases = [
            (Compare::Equal, BinaryOp::Neq),
            (Compare::OutputAtMost, BinaryOp::Gt),
            (Compare::OutputAtLeast, BinaryOp::Lt),
        ];

        for (compare, breaks) in cases {
            let (_, probes) = bind(by_hash(compare));
            assert_lost_keys_join_null_keys(&probes[0]);
            assert_extra_keys_probe(&probes[1], breaks);
        }
    }

    fn assert_lost_keys_join_null_keys(probe: &Probe) {
        let (_, lost, _) = joined(probe);
        let RelationalExpression::Join { on, .. } = lost else { panic!("{lost:?}") };
        assert_eq!(
            on.to_string(),
            "(((input.k0 IS NOT NULL) AND (output.k0 IS NOT NULL)) AND (input.k0 = output.k0)) \
             OR ((input.k0 IS NULL) AND (output.k0 IS NULL))"
        );
    }

    fn assert_extra_keys_probe(probe: &Probe, breaks: BinaryOp) {
        let (predicate, join, items) = joined(probe);
        let RelationalExpression::Join { kind, left, right, .. } = join else { panic!("{join:?}") };
        let breaks = is_true(binary(breaks, qualified("output", "total"), int(0)));
        let extra_output_key = all([is_null(qualified("input", "hit")), breaks]);
        let zero_input = ProjectionItem { expr: int(0), alias: ColumnName::new("input") };
        assert_eq!(*kind, JoinKind::Left);
        assert_eq!(renamed(left), &RelationName::new("output"));
        assert_eq!(renamed(right), &RelationName::new("input"));
        assert_eq!(predicate, &extra_output_key.into_expression());
        assert_eq!(items.get(1), Some(&zero_input));
    }

    #[test]
    fn keyed_totals_avoid_internal_column_name_collisions() {
        let on_c = Spec { subject: scan("c", None), table: "c", ..by_hash(Compare::Equal) };
        let every_name = ["total", "input", "output", "hit", "k0"].map(|name| (name, name));
        let summed = Spec { keys: &every_name, measures: sums("total"), ..on_c.clone() };
        let counted = Spec { keys: &[("k0", "hit"), ("total", "k0")], measures: counts(), ..on_c };
        let summed_slots = &["k0", "k1", "k2", "k3", "k4", "input", "output"][..];

        for (spec, columns) in [(summed, summed_slots), (counted, &["k0", "k1", "input", "output"])]
        {
            for probe in bind(spec).1 {
                assert_eq!(output_names(&probe), columns);
            }
        }
    }

    #[test]
    fn keyed_totals_promote_int_against_numeric_keys() {
        let keys = &[("id_int", "id_num")];
        let (totals, _) = bind(Spec { keys, measures: sums("n"), ..by_hash(Compare::Equal) });

        let cases = [
            ("2 5", "2.0 5", true),
            ("2 5", "2.5 5", false),
            ("2 5, 2 5, NULL 5", "2.0 10, NULL 5", true),
        ];
        assert_holds(&totals, ("id_int n", "id_num n"), &cases);
    }

    #[test]
    fn filtered_inputs_say_filtered_and_drop_rows_the_subject_filters_out() {
        let positive_a = filter(scan("t", None), gt(column("a"), int(0)));
        let subject = project(positive_a.clone(), &[(column("a"), "a")]);
        let (totals, probes) = bind(Spec { subject, ..ungrouped(Measure::Rows, Compare::Equal) });

        assert!(totals.input.filter.keeps_any());
        assert_eq!(probes[0].says, says(&[], "COUNT(*) = ", FROM_T_FILTERED));
        let cases = [("1, NULL, 0, 1", "1, 1", true), ("1, NULL, 0", "1, 0", false)];
        assert_holds(&totals, ("a", "a"), &cases);

        let subject = project(positive_a, &[(column("block_hash"), "hash")]);
        let (totals, probes) =
            bind(Spec { subject, measures: counts(), ..by_hash(Compare::Equal) });
        let catalog = catalog();
        let input = totals.input.filter.apply(table_relation(&catalog, "t")).unwrap().into_plan();

        for probe in &probes {
            let filtered_inputs = probe.rows.nodes().into_iter().filter(|node| **node == input);
            assert_eq!(probe.says, says(HASH_SAYS, ": COUNT(*) = ", FROM_T_FILTERED));
            assert_eq!(filtered_inputs.count(), 1);
        }
        let input = "s0 1, s0 0, s1 NULL";
        let cases = [
            (input, "s0", true),
            (input, "s0, s1", false),
            (input, "s0, s0", false),
            ("", "", true),
        ];
        assert_holds(&totals, ("block_hash a", "hash"), &cases);
    }
}
