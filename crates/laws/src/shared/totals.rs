use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{
    AggOp, ColumnName, IrError, JoinKind, Message, Piece, Probe, RelationName, ScalarExpression,
    SqlType, TableInstance, TableName,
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
        Measure::Sum(column) => Ok(AggOp::Sum(rows.col_ref(column)?)),
        Measure::Rows => Ok(AggOp::CountStar),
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
    use std::collections::BTreeMap;

    use sqlws_ir::{
        BinaryOp, Catalog, CellValue, ColumnName, ColumnRef, Decimal, JoinKind, LawName, Literal,
        Message, Numeric, Piece, Probe, ProjectionItem, RelationName, RelationalExpression, Row,
        ScalarExpression, SqlType, TableInstance, TableName, validate_plan,
    };

    use super::{Compare, InputSide, Measure, Totals};
    use crate::host::{Host, TableRef};
    use crate::params::Form;
    use crate::relation::Relation;
    use crate::shared::logic::{all, gt, int, is_null, is_true, lt, neq};
    use crate::shared::options::by::By;
    use crate::shared::options::filtered::Filtered;
    use crate::shared::world::World;
    use crate::site::Site;
    use crate::testing::{PublicHost, public_catalog};

    fn catalog() -> Catalog {
        public_catalog(&[("t", &[("a", SqlType::Int)]), ("u", &[("a", SqlType::Int)])])
    }

    fn t() -> TableRef {
        TableRef { schema: None, name: RelationName::new("t") }
    }

    fn rows(values: &[Option<i128>]) -> TableInstance {
        let rows = values
            .iter()
            .map(|value| Row { cells: vec![value.map_or(CellValue::Null, CellValue::Int)] })
            .collect();
        TableInstance { columns: vec![ColumnName::new("a")], rows }
    }

    fn holds(totals: &Totals, input: &[Option<i128>], output: &[Option<i128>]) -> bool {
        let tables = BTreeMap::from([(TableName::public("t"), rows(input))]);
        let subject = rows(output);
        totals.holds(&World::new(&subject, &tables)).unwrap()
    }

    fn only_probe(totals: &Totals, site: &Site<'_>, catalog: &Catalog) -> Probe {
        let mut probes = totals.probes(site).unwrap();
        assert_eq!(probes.len(), 1);
        let probe = probes.remove(0);
        assert!(validate_plan(catalog, &probe.rows).is_ok(), "{probe:?}");
        probe
    }

    fn counts(input_text: &str) -> Message {
        Message(vec![
            Piece::Text("COUNT(*) = ".to_owned()),
            Piece::Count(ColumnName::new("output")),
            Piece::Text(input_text.to_owned()),
            Piece::Count(ColumnName::new("input")),
        ])
    }

    fn rows_against_rows(site: &Site<'_>, filter: Filtered) -> Totals {
        let input = InputSide { table: t(), filter, measure: Measure::Rows };
        Totals::bind(site, input, Measure::Rows, By::default(), Compare::Equal).unwrap()
    }

    #[test]
    fn rows_measure_counts_and_says_count() {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = Relation::from_table(&catalog, &TableName::public("u")).unwrap();
        let site = Site { subject: &subject, host: &host, form: Form::Law };

        let totals = rows_against_rows(&site, Filtered::default());
        let probe = only_probe(&totals, &site, &catalog);

        assert_eq!(probe.says, counts(", COUNT(*) FROM public.t = "));
        assert!(holds(&totals, &[Some(1), Some(1)], &[None, Some(7)]));
        assert!(!holds(&totals, &[Some(1), Some(1)], &[Some(1)]));
        assert!(holds(&totals, &[], &[]));
        assert!(!holds(&totals, &[], &[None]));
    }

    #[test]
    fn filtered_input_says_filtered() {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let a = ScalarExpression::Column(ColumnRef::unqualified(ColumnName::new("a")));
        let positive = ScalarExpression::Binary {
            op: BinaryOp::Gt,
            left: Box::new(a.clone()),
            right: Box::new(ScalarExpression::Literal(Literal::Int(0))),
        };
        let scan = RelationalExpression::Scan { table: TableName::public("t"), alias: None };
        let query = RelationalExpression::Project {
            input: Box::new(RelationalExpression::Filter {
                input: Box::new(scan),
                predicate: positive,
            }),
            items: vec![ProjectionItem { expr: a, alias: ColumnName::new("a") }],
        };
        let subject = Relation::from_plan(&catalog, query).unwrap();
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let input = host.relation(&t()).unwrap();
        let filter = Filtered::bind(&LawName::new("preserves_count"), &site, &input, true).unwrap();
        assert!(filter.keeps_any());

        let totals = rows_against_rows(&site, filter);
        let probe = only_probe(&totals, &site, &catalog);

        assert_eq!(probe.says, counts(", COUNT(*) FROM public.t (filtered) = "));
        assert!(holds(&totals, &[Some(1), None, Some(0), Some(1)], &[Some(1), Some(1)]));
        assert!(!holds(&totals, &[Some(1), None, Some(0)], &[Some(1), Some(0)]));
    }

    fn keyed_catalog() -> Catalog {
        public_catalog(&[
            (
                "t",
                &[
                    ("block_hash", SqlType::Text),
                    ("a", SqlType::Int),
                    ("b", SqlType::Int),
                    ("id_int", SqlType::Int),
                    ("n", SqlType::Int),
                ],
            ),
            (
                "blocks",
                &[
                    ("hash", SqlType::Text),
                    ("x", SqlType::Int),
                    ("y", SqlType::Int),
                    ("tx_count", SqlType::Int),
                    ("id_num", SqlType::Numeric),
                    ("n", SqlType::Int),
                ],
            ),
            (
                "c",
                &[
                    ("total", SqlType::Int),
                    ("input", SqlType::Int),
                    ("output", SqlType::Int),
                    ("hit", SqlType::Int),
                    ("k0", SqlType::Int),
                ],
            ),
        ])
    }

    fn name(text: &str) -> ColumnName {
        ColumnName::new(text)
    }

    fn text(value: &str) -> CellValue {
        CellValue::Text(value.to_owned())
    }

    fn numeric(value: &str) -> CellValue {
        CellValue::Numeric(Numeric::Finite(Decimal::from_plain_str(value).unwrap()))
    }

    fn scan_subject<'c>(catalog: &'c Catalog, table: &str) -> Relation<'c> {
        let plan = RelationalExpression::Scan { table: TableName::public(table), alias: None };
        Relation::from_plan(catalog, plan).unwrap()
    }

    fn keyed(
        site: &Site<'_>,
        table: &str,
        keys: &[(&str, &str)],
        measures: (Measure, Measure),
        filter: Filtered,
    ) -> Totals {
        let table = TableRef { schema: None, name: RelationName::new(table) };
        let input_rows = site.host.relation(&table).unwrap();
        let pairs = keys.iter().map(|(input, output)| (name(input), name(output))).collect();
        let law = LawName::new("preserves_count");
        let by = By::bind(&law, &input_rows, site.subject, pairs).unwrap();
        let input = InputSide { table, filter, measure: measures.0 };
        Totals::bind(site, input, measures.1, by, Compare::Equal).unwrap()
    }

    fn tx_count() -> (Measure, Measure) {
        (Measure::Rows, Measure::Sum(name("tx_count")))
    }

    fn two_probes(totals: &Totals, site: &Site<'_>, catalog: &Catalog) -> Vec<Probe> {
        let probes = totals.probes(site).unwrap();
        assert_eq!(probes.len(), 2);
        for probe in &probes {
            assert!(validate_plan(catalog, &probe.rows).is_ok(), "{probe:?}");
        }
        probes
    }

    fn output_names(catalog: &Catalog, probe: &Probe) -> Vec<ColumnName> {
        let schema = validate_plan(catalog, &probe.rows).unwrap();
        schema.columns.into_iter().map(|column| column.name).collect()
    }

    fn instance(columns: &[&str], rows: &[&[CellValue]]) -> TableInstance {
        TableInstance {
            columns: columns.iter().map(|column| name(column)).collect(),
            rows: rows.iter().map(|cells| Row { cells: cells.to_vec() }).collect(),
        }
    }

    fn hashes(keys: &[CellValue]) -> TableInstance {
        let rows: Vec<&[CellValue]> = keys.iter().map(std::slice::from_ref).collect();
        instance(&["block_hash"], &rows)
    }

    fn blocks(rows: &[[CellValue; 2]]) -> TableInstance {
        let rows: Vec<&[CellValue]> = rows.iter().map(<[CellValue; 2]>::as_slice).collect();
        instance(&["hash", "tx_count"], &rows)
    }

    fn keyed_holds(totals: &Totals, input: TableInstance, output: &TableInstance) -> bool {
        let tables = BTreeMap::from([(TableName::public("t"), input)]);
        totals.holds(&World::new(output, &tables)).unwrap()
    }

    fn measure_pieces(output_text: &str, input_text: &str) -> [Piece; 4] {
        [
            Piece::Text(output_text.to_owned()),
            Piece::Count(name("output")),
            Piece::Text(input_text.to_owned()),
            Piece::Count(name("input")),
        ]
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

    fn qualified(relation: &str, column: &str) -> ScalarExpression {
        ScalarExpression::Column(ColumnRef::qualified(RelationName::new(relation), name(column)))
    }

    fn count_subplans(plan: &RelationalExpression, wanted: &RelationalExpression) -> usize {
        let here = usize::from(plan == wanted);
        let below = match plan {
            RelationalExpression::Scan { .. } => 0,
            RelationalExpression::Filter { input, .. }
            | RelationalExpression::Project { input, .. }
            | RelationalExpression::Aggregate { input, .. }
            | RelationalExpression::Limit { input, .. }
            | RelationalExpression::Distinct { input }
            | RelationalExpression::Rename { input, .. } => count_subplans(input, wanted),
            RelationalExpression::Join { left, right, .. } => {
                count_subplans(left, wanted) + count_subplans(right, wanted)
            }
        };
        here + below
    }

    #[test]
    fn keyed_totals_produce_two_valid_probes_and_keyed_sentence() {
        let catalog = keyed_catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = scan_subject(&catalog, "blocks");
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let tail = measure_pieces(": SUM(tx_count) = ", ", COUNT(*) FROM public.t = ");

        let single = keyed(&site, "t", &[("block_hash", "hash")], tx_count(), Filtered::default());
        let double = keyed(&site, "t", &[("a", "x"), ("b", "y")], tx_count(), Filtered::default());

        let mut single_says = vec![Piece::Text("key hash = ".to_owned()), Piece::Value(name("k0"))];
        single_says.extend(tail.clone());
        for probe in two_probes(&single, &site, &catalog) {
            assert_eq!(output_names(&catalog, &probe), [name("k0"), name("input"), name("output")]);
            assert_eq!(probe.says, Message(single_says.clone()));
        }
        let mut double_says = vec![
            Piece::Text("key x = ".to_owned()),
            Piece::Value(name("k0")),
            Piece::Text(", y = ".to_owned()),
            Piece::Value(name("k1")),
        ];
        double_says.extend(tail);
        for probe in two_probes(&double, &site, &catalog) {
            assert_eq!(
                output_names(&catalog, &probe),
                [name("k0"), name("k1"), name("input"), name("output")]
            );
            assert_eq!(probe.says, Message(double_says.clone()));
        }
    }

    #[test]
    fn keyed_totals_match_null_keys_and_catch_one_sided_nulls() {
        let catalog = keyed_catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = scan_subject(&catalog, "blocks");
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let totals = keyed(&site, "t", &[("block_hash", "hash")], tx_count(), Filtered::default());
        let (null, one) = (CellValue::Null, CellValue::Int(1));
        let same_null_keys = "(((input.k0 IS NOT NULL) AND (output.k0 IS NOT NULL)) AND \
                              (input.k0 = output.k0)) OR ((input.k0 IS NULL) AND (output.k0 IS NULL))";

        let probes = two_probes(&totals, &site, &catalog);
        let (_, lost, _) = joined(&probes[0]);
        let RelationalExpression::Join { on, .. } = lost else { panic!("{lost:?}") };

        assert_eq!(on.to_string(), same_null_keys);
        assert!(keyed_holds(
            &totals,
            hashes(&[null.clone(), null.clone()]),
            &blocks(&[[null.clone(), one.clone()], [null.clone(), one.clone()]])
        ));
        assert!(keyed_holds(&totals, hashes(&[]), &blocks(&[])));
        assert!(!keyed_holds(
            &totals,
            hashes(&[null.clone(), text("s0")]),
            &blocks(&[[text("s0"), one.clone()]])
        ));
        assert!(!keyed_holds(
            &totals,
            hashes(&[text("s0")]),
            &blocks(&[[text("s0"), one.clone()], [null.clone(), one.clone()]])
        ));
        assert!(keyed_holds(
            &totals,
            hashes(&[text("s0"), text("s0")]),
            &blocks(&[
                [text("s0"), CellValue::Int(2)],
                [text("s1"), CellValue::Int(0)],
                [text("s2"), null],
            ])
        ));
        assert!(!keyed_holds(
            &totals,
            hashes(&[text("s0"), text("s0")]),
            &blocks(&[[text("s0"), one]])
        ));
    }

    #[test]
    fn keyed_totals_probe_two_catches_extra_output_key() {
        let catalog = keyed_catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = scan_subject(&catalog, "blocks");
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let totals = keyed(&site, "t", &[("block_hash", "hash")], tx_count(), Filtered::default());
        let extra_output_key = all([
            is_null(qualified("input", "hit")),
            is_true(neq(qualified("output", "total"), int(0))),
        ]);

        let probes = two_probes(&totals, &site, &catalog);
        let (predicate, join, items) = joined(&probes[1]);
        let RelationalExpression::Join { kind, left, right, .. } = join else { panic!("{join:?}") };

        assert_eq!(*kind, JoinKind::Left);
        assert_eq!(renamed(left), &RelationName::new("output"));
        assert_eq!(renamed(right), &RelationName::new("input"));
        assert_eq!(predicate, &extra_output_key.into_expression());
        assert_eq!(
            items.get(1),
            Some(&ProjectionItem {
                expr: ScalarExpression::Literal(Literal::Int(0)),
                alias: name("input")
            })
        );
        assert!(!keyed_holds(&totals, hashes(&[]), &blocks(&[[text("s1"), CellValue::Int(1)]])));
        assert!(keyed_holds(&totals, hashes(&[]), &blocks(&[[text("s1"), CellValue::Int(0)]])));
    }

    #[test]
    fn keyed_totals_avoid_internal_column_name_collisions() {
        let catalog = keyed_catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = scan_subject(&catalog, "c");
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let every_name = [
            ("total", "total"),
            ("input", "input"),
            ("output", "output"),
            ("hit", "hit"),
            ("k0", "k0"),
        ];
        let sums = (Measure::Sum(name("total")), Measure::Sum(name("total")));
        let slots = ["k0", "k1", "k2", "k3", "k4", "input", "output"].map(name);

        let summed = keyed(&site, "c", &every_name, sums, Filtered::default());
        let counted = keyed(
            &site,
            "c",
            &[("k0", "hit"), ("total", "k0")],
            (Measure::Rows, Measure::Rows),
            Filtered::default(),
        );

        for probe in two_probes(&summed, &site, &catalog) {
            assert_eq!(output_names(&catalog, &probe), slots);
        }
        for probe in two_probes(&counted, &site, &catalog) {
            assert_eq!(
                output_names(&catalog, &probe),
                [name("k0"), name("k1"), name("input"), name("output")]
            );
        }
    }

    #[test]
    fn keyed_totals_promote_int_against_numeric_keys() {
        let catalog = keyed_catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = scan_subject(&catalog, "blocks");
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let sums = (Measure::Sum(name("n")), Measure::Sum(name("n")));
        let totals = keyed(&site, "t", &[("id_int", "id_num")], sums, Filtered::default());
        let five = CellValue::Int(5);
        let input = |rows: &[&[CellValue]]| instance(&["id_int", "n"], rows);
        let output = |rows: &[&[CellValue]]| instance(&["id_num", "n"], rows);
        let two = [CellValue::Int(2), five.clone()];

        assert_eq!(two_probes(&totals, &site, &catalog).len(), 2);
        assert!(keyed_holds(&totals, input(&[&two]), &output(&[&[numeric("2.0"), five.clone()]])));
        assert!(!keyed_holds(&totals, input(&[&two]), &output(&[&[numeric("2.5"), five.clone()]])));
        assert!(keyed_holds(
            &totals,
            input(&[&two, &two, &[CellValue::Null, five.clone()]]),
            &output(&[&[numeric("2"), CellValue::Int(10)], &[CellValue::Null, five]])
        ));
    }

    #[test]
    fn keyed_filtered_totals() {
        let catalog = keyed_catalog();
        let host = PublicHost { catalog: &catalog };
        let a = ScalarExpression::Column(ColumnRef::unqualified(name("a")));
        let block_hash = ScalarExpression::Column(ColumnRef::unqualified(name("block_hash")));
        let positive = ScalarExpression::Binary {
            op: BinaryOp::Gt,
            left: Box::new(a),
            right: Box::new(ScalarExpression::Literal(Literal::Int(0))),
        };
        let scan = RelationalExpression::Scan { table: TableName::public("t"), alias: None };
        let query = RelationalExpression::Project {
            input: Box::new(RelationalExpression::Filter {
                input: Box::new(scan),
                predicate: positive,
            }),
            items: vec![ProjectionItem { expr: block_hash, alias: name("hash") }],
        };
        let subject = Relation::from_plan(&catalog, query).unwrap();
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let input = host.relation(&t()).unwrap();
        let filter = Filtered::bind(&LawName::new("preserves_count"), &site, &input, true).unwrap();
        let filtered_input = filter.apply(input).unwrap().into_plan();
        let rows = (Measure::Rows, Measure::Rows);
        let totals = keyed(&site, "t", &[("block_hash", "hash")], rows, filter);
        let mut says = vec![Piece::Text("key hash = ".to_owned()), Piece::Value(name("k0"))];
        says.extend(measure_pieces(": COUNT(*) = ", ", COUNT(*) FROM public.t (filtered) = "));
        let input_rows = || {
            let (s0, s1) = (text("s0"), text("s1"));
            let one = CellValue::Int(1);
            instance(
                &["block_hash", "a"],
                &[&[s0.clone(), one], &[s0, CellValue::Int(0)], &[s1, CellValue::Null]],
            )
        };
        let output = |keys: &[&str]| {
            let rows: Vec<[CellValue; 1]> = keys.iter().map(|key| [text(key)]).collect();
            let rows: Vec<&[CellValue]> = rows.iter().map(<[CellValue; 1]>::as_slice).collect();
            instance(&["hash"], &rows)
        };

        for probe in two_probes(&totals, &site, &catalog) {
            assert_eq!(probe.says, Message(says.clone()));
            assert_eq!(count_subplans(&probe.rows, &filtered_input), 1);
        }
        assert!(keyed_holds(&totals, input_rows(), &output(&["s0"])));
        assert!(!keyed_holds(&totals, input_rows(), &output(&["s0", "s1"])));
        assert!(!keyed_holds(&totals, input_rows(), &output(&["s0", "s0"])));
        assert!(keyed_holds(&totals, instance(&["block_hash", "a"], &[]), &output(&[])));
    }

    fn ungrouped(site: &Site<'_>, output: Measure, compare: Compare) -> Totals {
        let input = InputSide { table: t(), filter: Filtered::default(), measure: Measure::Rows };
        Totals::bind(site, input, output, By::default(), compare).unwrap()
    }

    fn sums_a() -> Message {
        Message(measure_pieces("SUM(a) = ", ", COUNT(*) FROM public.t = ").to_vec())
    }

    #[test]
    fn output_at_most_ungrouped_and_summed() {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = Relation::from_table(&catalog, &TableName::public("u")).unwrap();
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let rows = ungrouped(&site, Measure::Rows, Compare::OutputAtMost);
        let summed = ungrouped(&site, Measure::Sum(name("a")), Compare::OutputAtMost);

        assert_eq!(only_probe(&rows, &site, &catalog).says, counts(", COUNT(*) FROM public.t = "));
        assert_eq!(only_probe(&summed, &site, &catalog).says, sums_a());
        assert!(holds(&rows, &[], &[]));
        assert!(holds(&rows, &[Some(1), Some(1)], &[Some(7)]));
        assert!(holds(&rows, &[Some(1), Some(1)], &[]));
        assert!(holds(&rows, &[Some(1), Some(1)], &[None, Some(7)]));
        assert!(!holds(&rows, &[Some(1)], &[Some(7), Some(7)]));
        assert!(!holds(&rows, &[], &[None]));
        assert!(holds(&summed, &[], &[None]));
        assert!(holds(&summed, &[Some(1)], &[Some(-3)]));
        assert!(holds(&summed, &[], &[Some(-2)]));
        assert!(!holds(&summed, &[Some(1)], &[Some(2)]));
    }

    #[test]
    fn output_at_least_ungrouped_and_summed() {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = Relation::from_table(&catalog, &TableName::public("u")).unwrap();
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let rows = ungrouped(&site, Measure::Rows, Compare::OutputAtLeast);
        let summed = ungrouped(&site, Measure::Sum(name("a")), Compare::OutputAtLeast);

        assert_eq!(only_probe(&rows, &site, &catalog).says, counts(", COUNT(*) FROM public.t = "));
        assert_eq!(only_probe(&summed, &site, &catalog).says, sums_a());
        assert!(holds(&rows, &[], &[]));
        assert!(holds(&rows, &[Some(1)], &[Some(7), Some(7)]));
        assert!(holds(&rows, &[], &[None]));
        assert!(!holds(&rows, &[Some(1), Some(1)], &[Some(7)]));
        assert!(!holds(&rows, &[Some(1)], &[]));
        assert!(holds(&summed, &[], &[None]));
        assert!(!holds(&summed, &[Some(1)], &[None]));
        assert!(!holds(&summed, &[], &[Some(-1)]));
        assert!(holds(&summed, &[Some(1)], &[Some(3), None]));
    }

    fn hash_totals(site: &Site<'_>, compare: Compare) -> Totals {
        let input_rows = site.host.relation(&t()).unwrap();
        let pairs = vec![(name("block_hash"), name("hash"))];
        let by = By::bind(&LawName::new("at_most_once"), &input_rows, site.subject, pairs).unwrap();
        let input = InputSide { table: t(), filter: Filtered::default(), measure: Measure::Rows };
        Totals::bind(site, input, Measure::Sum(name("tx_count")), by, compare).unwrap()
    }

    fn extra_key_predicate(
        totals: &Totals,
        site: &Site<'_>,
        catalog: &Catalog,
    ) -> ScalarExpression {
        let probes = two_probes(totals, site, catalog);
        let (predicate, _, _) = joined(&probes[1]);
        predicate.clone()
    }

    #[test]
    fn keyed_output_at_most_allows_dropped_keys_and_rejects_excess_or_positive_extra_key() {
        let catalog = keyed_catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = scan_subject(&catalog, "blocks");
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let totals = hash_totals(&site, Compare::OutputAtMost);
        let positive_extra_key = all([
            is_null(qualified("input", "hit")),
            is_true(gt(qualified("output", "total"), int(0))),
        ]);
        let (s0, s1, null) = (text("s0"), text("s1"), CellValue::Null);
        let extra = |total: CellValue| blocks(&[[s1.clone(), total]]);

        assert_eq!(
            extra_key_predicate(&totals, &site, &catalog),
            positive_extra_key.into_expression()
        );
        assert!(keyed_holds(&totals, hashes(&[s0.clone(), s0.clone()]), &blocks(&[])));
        assert!(keyed_holds(
            &totals,
            hashes(&[s0.clone(), s0.clone()]),
            &blocks(&[[s0, CellValue::Int(1)]])
        ));
        assert!(keyed_holds(&totals, hashes(&[]), &extra(CellValue::Int(0))));
        assert!(keyed_holds(&totals, hashes(&[]), &extra(null.clone())));
        assert!(keyed_holds(&totals, hashes(&[]), &extra(CellValue::Int(-2))));
        assert!(!keyed_holds(&totals, hashes(&[]), &extra(CellValue::Int(1))));
        assert!(keyed_holds(&totals, hashes(std::slice::from_ref(&null)), &blocks(&[])));
        assert!(!keyed_holds(&totals, hashes(&[]), &blocks(&[[null, CellValue::Int(1)]])));
    }

    #[test]
    fn keyed_output_at_least_allows_extra_keys_and_catches_dropped_or_negative_extra_key() {
        let catalog = keyed_catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = scan_subject(&catalog, "blocks");
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let totals = hash_totals(&site, Compare::OutputAtLeast);
        let negative_extra_key = all([
            is_null(qualified("input", "hit")),
            is_true(lt(qualified("output", "total"), int(0))),
        ]);
        let (s0, s1, null) = (text("s0"), text("s1"), CellValue::Null);

        assert_eq!(
            extra_key_predicate(&totals, &site, &catalog),
            negative_extra_key.into_expression()
        );
        assert!(keyed_holds(
            &totals,
            hashes(std::slice::from_ref(&s0)),
            &blocks(&[[s0.clone(), CellValue::Int(3)], [s1.clone(), CellValue::Int(1)]])
        ));
        assert!(!keyed_holds(&totals, hashes(std::slice::from_ref(&s0)), &blocks(&[])));
        assert!(!keyed_holds(
            &totals,
            hashes(std::slice::from_ref(&s0)),
            &blocks(&[[s0, null.clone()]])
        ));
        assert!(!keyed_holds(&totals, hashes(&[]), &blocks(&[[s1, CellValue::Int(-1)]])));
        assert!(keyed_holds(&totals, hashes(&[]), &blocks(&[[null.clone(), CellValue::Int(1)]])));
        assert!(!keyed_holds(&totals, hashes(&[null]), &blocks(&[])));
    }
}
