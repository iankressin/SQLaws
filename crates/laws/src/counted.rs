//! The rows that feed the aggregates behind an output column.

use std::collections::BTreeSet;

use sqlws_ir::{
    AggregateExpression, Catalog, ColumnName, ColumnRef, IrError, LawName, RelationalExpression,
    ScalarExpression, validate_plan,
};

use crate::law::LawError;
use crate::relation::Relation;
use crate::shared::logic::is_not_null;

/// The rows that one aggregate reads, as they leave `FROM`, `JOIN` and `WHERE`. A row whose
/// argument is `NULL` is left out, because the aggregate skips it.
#[derive(Debug, Clone)]
pub(crate) struct CountedRows<'c> {
    pub(crate) rows: Relation<'c>,
    group_by: Vec<ScalarExpression>,
}

impl<'c> CountedRows<'c> {
    /// The rows with `columns` only, followed by one column for each grouping key. Also returns
    /// the names of the key columns.
    pub(crate) fn keep(
        self,
        columns: &[ColumnName],
    ) -> Result<(Relation<'c>, Vec<ColumnName>), IrError> {
        let kept = columns.iter().map(|column| Ok((self.rows.col(column)?, column.clone())));
        let mut items = kept.collect::<Result<Vec<_>, IrError>>()?;
        let mut keys = Vec::with_capacity(self.group_by.len());
        for (index, key) in self.group_by.into_iter().enumerate() {
            let mut name = ColumnName::new(format!("group_{index}"));
            while columns.contains(&name) {
                name = ColumnName::new(format!("{name}_"));
            }
            keys.push(name.clone());
            items.push((key, name));
        }
        Ok((self.rows.project(items)?, keys))
    }
}

/// The rows of each aggregate that the output column `output` of `query` reads.
pub(crate) fn rows_behind<'c>(
    law: &LawName,
    query: &Relation<'c>,
    output: &ColumnName,
) -> Result<Vec<CountedRows<'c>>, LawError> {
    let catalog = query.catalog();
    let mut found: Vec<CountedRows<'c>> = Vec::new();
    for aggregate in aggregates_behind(catalog, query.plan(), [&query.col_ref(output)?])? {
        let Some(counted) = aggregate.counted_rows(catalog)? else {
            return Err(LawError::NestedAggregate { law: law.clone(), output: output.clone() });
        };
        let same = |known: &CountedRows<'_>| {
            known.rows.plan() == counted.rows.plan() && known.group_by == counted.group_by
        };
        if !found.iter().any(same) {
            found.push(counted);
        }
    }
    if found.is_empty() {
        return Err(LawError::ReadsNoAggregate { law: law.clone(), output: output.clone() });
    }
    Ok(found)
}

struct Aggregate<'p> {
    input: &'p RelationalExpression,
    group_by: &'p [ColumnRef],
    expression: &'p AggregateExpression,
}

impl Aggregate<'_> {
    /// `None` if the argument reads another aggregate.
    fn counted_rows<'c>(&self, catalog: &'c Catalog) -> Result<Option<CountedRows<'c>>, IrError> {
        let column = |column: &ColumnRef| ScalarExpression::Column(column.clone());
        let mut group_by: Vec<_> = self.group_by.iter().map(column).collect();
        let mut argument = self.expression.op.column().map(column);
        let mut rows = self.input;
        // SQL: an aggregate reads its argument, FILTER condition and keys from the rows after WHERE.
        // The projection below it computes them and drops the columns that it does not read.
        while let RelationalExpression::Project { input, items } = rows {
            let projected = validate_plan(catalog, rows)?;
            let mut source = |column: &ColumnRef| {
                let item = items.get(projected.position(column)?);
                let expr = item.map(|item| item.expr.clone());
                expr.ok_or_else(|| IrError::UnknownColumn(column.clone()))
            };
            for key in &mut group_by {
                *key = key.try_map_columns(&mut source)?;
            }
            argument = argument.map(|value| value.try_map_columns(&mut source)).transpose()?;
            rows = input;
        }
        let relation = Relation::from_plan(catalog, rows.clone())?;
        let Some(argument) = argument else {
            return Ok(Some(CountedRows { rows: relation, group_by }));
        };
        if !aggregates_behind(catalog, rows, argument.columns())?.is_empty() {
            return Ok(None);
        }
        // SQL: an aggregate skips NULL arguments, and FILTER supplies NULL for each row it drops.
        let rows = relation.filter(is_not_null(argument))?;
        Ok(Some(CountedRows { rows, group_by }))
    }
}

/// The nearest aggregates below `columns`, which are output columns of `plan`.
fn aggregates_behind<'p, 'r>(
    catalog: &Catalog,
    plan: &'p RelationalExpression,
    columns: impl IntoIterator<Item = &'r ColumnRef>,
) -> Result<Vec<Aggregate<'p>>, IrError> {
    let schema = validate_plan(catalog, plan)?;
    let positions = columns.into_iter().map(|column| schema.position(column));
    let positions = positions.collect::<Result<BTreeSet<_>, IrError>>()?;
    let mut found = Vec::new();
    for position in positions {
        found.extend(aggregates_at(catalog, plan, position)?);
    }
    Ok(found)
}

fn aggregates_at<'p>(
    catalog: &Catalog,
    plan: &'p RelationalExpression,
    position: usize,
) -> Result<Vec<Aggregate<'p>>, IrError> {
    if let RelationalExpression::Aggregate { input, group_by, aggregates } = plan {
        if let Some(key) = group_by.get(position) {
            return aggregates_behind(catalog, input, [key]);
        }
        let index = position.checked_sub(group_by.len());
        let expression = index.and_then(|index| aggregates.get(index));
        let aggregate = expression.map(|expression| Aggregate { input, group_by, expression });
        return Ok(aggregate.into_iter().collect());
    }
    if let RelationalExpression::Project { input, items } = plan {
        let item = items.get(position).map(|item| item.expr.columns());
        return aggregates_behind(catalog, input, item.unwrap_or_default());
    }
    if let RelationalExpression::Join { left, right, .. } = plan {
        let width = validate_plan(catalog, left)?.columns.len();
        return match position.checked_sub(width) {
            None => aggregates_at(catalog, left, position),
            Some(position) => aggregates_at(catalog, right, position),
        };
    }
    // SQL: every other operator keeps the columns of its inputs in place. UNION ALL has two inputs.
    let mut found = Vec::new();
    for input in plan.inputs() {
        found.extend(aggregates_at(catalog, input, position)?);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{AggFunc, AggOp, BinaryOp, JoinKind, Literal, RelationName};

    use super::*;
    use crate::shared::logic::{always, eq, int};
    use crate::testing::{
        binary, coalesce, column, filter, law, name, names, plus, project, qualified, scan,
        schema_catalog,
    };

    type Plan = RelationalExpression;

    fn catalog() -> Catalog {
        schema_catalog(&[
            "readings: period text, start int, stop int, units int",
            "labels: period text, stop int, label text",
        ])
    }

    fn reference(text: &str) -> ColumnRef {
        match text.split_once('.') {
            Some((scope, column)) => ColumnRef::qualified(RelationName::new(scope), name(column)),
            None => ColumnRef::unqualified(name(text)),
        }
    }

    fn sum(argument: &str) -> AggOp {
        AggOp::of(AggFunc::Sum, reference(argument))
    }

    fn group(input: Plan, keys: &[&str], aggregates: &[(AggOp, &str)]) -> Plan {
        let aggregates = aggregates.iter();
        let aggregates = aggregates
            .map(|(op, alias)| AggregateExpression { op: op.clone(), alias: name(alias) })
            .collect();
        let group_by = keys.iter().copied().map(reference).collect();
        Plan::Aggregate { input: Box::new(input), group_by, aggregates }
    }

    fn rename(input: Plan, alias: &str) -> Plan {
        Plan::Rename { input: Box::new(input), alias: RelationName::new(alias) }
    }

    fn join(kind: JoinKind, left: Plan, right: Plan, on: ScalarExpression) -> Plan {
        Plan::Join { kind, left: Box::new(left), right: Box::new(right), on }
    }

    fn readings() -> Plan {
        scan("readings", None)
    }

    fn only(period: &str) -> Plan {
        let period = ScalarExpression::Literal(Literal::Text(period.to_owned()));
        filter(readings(), eq(column("period"), period))
    }

    fn total(input: Plan, alias: &str) -> Plan {
        project(group(input, &[], &[(sum("units"), "v")]), &[(column("v"), alias)])
    }

    /// Each counted plan on one line, from its projection down to its scans.
    fn behind(plan: Plan, output: &str) -> Result<Vec<String>, String> {
        let catalog = catalog();
        let query = Relation::from_plan(&catalog, plan).unwrap();
        let found = rows_behind(&law("apart"), &query, &name(output));
        let kept = found.map_err(|error| error.to_string())?.into_iter().map(|counted| {
            let (rows, _) = counted.keep(&names(&["start"])).map_err(|error| error.to_string())?;
            Ok(rows.plan().to_string().lines().map(str::trim).collect::<Vec<_>>().join(" < "))
        });
        kept.collect()
    }

    const START: &str = "Project [public.readings.start AS start]";
    const PRESENT: &str = "Filter [units IS NOT NULL] < Scan public.readings";

    #[test]
    fn a_top_level_aggregate_gives_its_rows_without_null_arguments() {
        let count = group(only("day"), &[], &[(AggOp::count_star(), "n")]);
        let both = group(readings(), &[], &[(sum("units"), "v"), (AggOp::count_star(), "n")]);
        let share = project(both, &[(plus(column("v"), column("n")), "total")]);
        let cases = [
            (total(readings(), "total"), vec![format!("{START} < {PRESENT}")]),
            (
                project(count, &[(column("n"), "total")]),
                vec![format!("{START} < Filter [period = 'day'] < Scan public.readings")],
            ),
            (
                share,
                vec![format!("{START} < {PRESENT}"), format!("{START} < Scan public.readings")],
            ),
        ];
        for (plan, expected) in cases {
            assert_eq!(behind(plan, "total"), Ok(expected));
        }
    }

    #[test]
    fn joined_totals_give_one_set_of_rows_for_each_aggregate() {
        let side = |period: &str, alias| rename(total(only(period), "v"), alias);
        let rows = |period: &str| {
            let read = format!("Filter [period = '{period}'] < Scan public.readings");
            format!("{START} < Filter [units IS NOT NULL] < {read}")
        };
        let added = |left: &str, right: &str| {
            let both = join(
                JoinKind::Inner,
                side(left, "a"),
                side(right, "b"),
                always().into_expression(),
            );
            let value = |scope| coalesce(qualified(scope, "v"), int(0));
            project(both, &[(plus(value("a"), value("b")), "total"), (value("b"), "last")])
        };
        assert_eq!(behind(added("hour", "day"), "total"), Ok(vec![rows("hour"), rows("day")]));
        assert_eq!(behind(added("hour", "day"), "last"), Ok(vec![rows("day")]));
        assert_eq!(behind(added("hour", "hour"), "total"), Ok(vec![rows("hour")]));
    }

    #[test]
    fn a_union_gives_the_rows_of_the_aggregates_on_both_sides() {
        let union = |left, right| Plan::UnionAll { left: Box::new(left), right: Box::new(right) };
        let rows = |period: &str| {
            let read = format!("Filter [period = '{period}'] < Scan public.readings");
            format!("{START} < Filter [units IS NOT NULL] < {read}")
        };
        let both = union(total(only("hour"), "total"), total(only("day"), "other"));
        let half = union(total(only("hour"), "total"), project(readings(), &[(int(1), "total")]));
        let nested = group(rename(both.clone(), "u"), &[], &[(sum("total"), "total")]);
        let nests = "aggregates the result of another aggregate, so its rows cannot be compared";
        assert_eq!(behind(both, "total"), Ok(vec![rows("hour"), rows("day")]));
        assert_eq!(behind(half, "total"), Ok(vec![rows("hour")]));
        assert_eq!(behind(nested, "total"), Err(format!("`apart`: `total` {nests}")));
    }

    #[test]
    fn grouping_keys_follow_the_kept_columns_under_free_names() {
        let grouped = |keys| {
            let groups = group(readings(), keys, &[(AggOp::count_star(), "n")]);
            let having = filter(groups, binary(BinaryOp::Gt, column("n"), int(1)));
            project(having, &[(column("n"), "total"), (column("period"), "period")])
        };
        let one = "Project [public.readings.start AS start, period AS group_0]";
        let two = "Project [public.readings.start AS start, period AS group_0, start AS group_1]";
        for (keys, kept) in [(&["period"][..], one), (&["period", "start"], two)] {
            let expected = format!("{kept} < Scan public.readings");
            assert_eq!(behind(grouped(keys), "total"), Ok(vec![expected]));
        }

        let catalog = catalog();
        let query = Relation::from_plan(&catalog, {
            let crowded = project(readings(), &[(column("period"), "group_0")]);
            group(rename(crowded, "r"), &["group_0"], &[(AggOp::count_star(), "n")])
        })
        .unwrap();
        let [counted] = <[_; 1]>::try_from(rows_behind(&law("apart"), &query, &name("n")).unwrap())
            .expect("one aggregate");
        let (rows, keys) = counted.keep(&names(&["group_0"])).unwrap();
        assert_eq!(rows.column_names(), names(&["group_0", "group_0_"]));
        assert_eq!(keys, names(&["group_0_"]));
    }

    #[test]
    fn computed_arguments_filters_and_keys_are_read_from_the_rows_below_their_projection() {
        let kept = eq(column("period"), column("period"));
        let computed = project(
            readings(),
            &[
                (binary(BinaryOp::When, kept.clone(), column("units")), "__expr_0"),
                (plus(column("start"), int(1)), "__expr_1"),
            ],
        );
        let groups = group(computed, &["__expr_1"], &[(sum("__expr_0"), "total")]);
        let expected = "Project [public.readings.start AS start, start + 1 AS group_0] < \
                        Filter [CASE WHEN period = period THEN units END IS NOT NULL] < \
                        Scan public.readings";
        let rows = behind(groups, "total").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].replace("(CASE", "CASE").replace("END)", "END"), expected);
    }

    #[test]
    fn a_cte_or_a_merged_join_column_resolves_against_the_rows_after_from() {
        let picked = project(readings(), &[(column("stop"), "start"), (column("units"), "units")]);
        let from_cte = group(rename(picked, "picked"), &[], &[(sum("units"), "total")]);
        let expected = "Project [picked.start AS start] < Filter [units IS NOT NULL] < \
                        Rename AS picked < Project [stop AS start, units AS units] < \
                        Scan public.readings";
        assert_eq!(behind(from_cte, "total"), Ok(vec![expected.to_owned()]));

        let period = || coalesce(qualified("r", "period"), qualified("l", "period"));
        let full = join(
            JoinKind::Full,
            scan("readings", Some("r")),
            scan("labels", Some("l")),
            eq(qualified("r", "period"), qualified("l", "period")),
        );
        let merged = project(full, &[(period(), "period"), (qualified("r", "units"), "r.units")]);
        let units = ColumnRef::unqualified(name("r.units"));
        let groups = group(merged, &["period"], &[(AggOp::of(AggFunc::Sum, units), "total")]);
        let expected = "Project [r.start AS start, COALESCE(r.period, l.period) AS group_0] < \
                        Filter [r.units IS NOT NULL] < Join [FULL ON r.period = l.period] < \
                        Scan public.readings AS r < Scan public.labels AS l";
        assert_eq!(behind(groups, "total"), Ok(vec![expected.to_owned()]));
    }

    #[test]
    fn a_correlated_total_keeps_its_correlation_key() {
        let groups = group(readings(), &["period"], &[(sum("units"), "v")]);
        let groups = project(groups, &[(column("period"), "k0"), (column("v"), "v")]);
        let on = eq(qualified("s", "k0"), qualified("l", "period"));
        let rows = join(JoinKind::Left, scan("labels", Some("l")), rename(groups, "s"), on);
        let query = project(rows, &[(coalesce(qualified("s", "v"), int(0)), "total")]);
        let expected =
            format!("Project [public.readings.start AS start, period AS group_0] < {PRESENT}");
        assert_eq!(behind(query, "total"), Ok(vec![expected]));
    }

    #[test]
    fn a_grouping_key_is_followed_to_the_aggregate_that_computed_it() {
        let inner = group(readings(), &["period"], &[(AggOp::count_star(), "n")]);
        let outer = group(rename(inner, "p"), &["n"], &[(AggOp::count_star(), "groups")]);
        let expected = "Project [public.readings.start AS start, period AS group_0] < \
                        Scan public.readings";
        assert_eq!(behind(outer.clone(), "n"), Ok(vec![expected.to_owned()]));
        assert_eq!(behind(outer, "groups"), Err("unknown column `start`".to_owned()));
    }

    #[test]
    fn refusals_name_the_output_column() {
        let by_period = group(readings(), &["period"], &[(sum("units"), "units")]);
        let nested = group(rename(by_period.clone(), "p"), &[], &[(sum("units"), "total")]);
        let filtered = project(
            rename(by_period.clone(), "p"),
            &[(binary(BinaryOp::When, eq(column("units"), int(1)), int(1)), "__expr_0")],
        );
        let nested_filter = group(filtered, &[], &[(sum("__expr_0"), "total")]);
        let both_stop = join(
            JoinKind::Inner,
            scan("readings", None),
            scan("labels", None),
            always().into_expression(),
        );
        let none = "reads no aggregate, so no rows are behind it";
        let nests = "aggregates the result of another aggregate, so its rows cannot be compared";
        for (plan, output, expected) in [
            (by_period, "period", format!("`apart`: `period` {none}")),
            (readings(), "units", format!("`apart`: `units` {none}")),
            (project(readings(), &[(int(1), "one")]), "one", format!("`apart`: `one` {none}")),
            (nested, "total", format!("`apart`: `total` {nests}")),
            (nested_filter, "total", format!("`apart`: `total` {nests}")),
            (total(readings(), "total"), "sum", "unknown column `sum`".to_owned()),
            (both_stop.clone(), "stop", "ambiguous column `stop`".to_owned()),
        ] {
            assert_eq!(behind(plan, output), Err(expected));
        }

        let catalog = catalog();
        let counted = |plan| {
            let query = Relation::from_plan(&catalog, plan).unwrap();
            rows_behind(&law("apart"), &query, &name("n")).unwrap().remove(0)
        };
        let joined = counted(group(both_stop, &[], &[(AggOp::count_star(), "n")]));
        let ambiguous = Err(IrError::AmbiguousColumn(name("stop")));
        assert_eq!(joined.keep(&names(&["start", "stop"])).map(|(_, keys)| keys), ambiguous);
        let single = counted(group(readings(), &[], &[(AggOp::count_star(), "n")]));
        let missing = IrError::UnknownColumn(ColumnRef::unqualified(name("label")));
        assert_eq!(single.keep(&names(&["label"])).map(|(_, keys)| keys), Err(missing));
    }
}
