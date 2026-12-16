use std::collections::BTreeMap;

use sqlws_ir::{
    AggOp, ColumnName, ColumnRef, IrError, JoinKind, Message, Probe, RelationName, ScalarExpression,
};

use crate::relation::Relation;
use crate::shared::logic::{TwoValued, all, gt, int, is_true, not, same};

#[derive(Debug, Clone)]
pub(crate) struct PairProbes<'c> {
    pub(crate) equal: Relation<'c>,
    pub(crate) distinct: Relation<'c>,
    slots: BTreeMap<ColumnName, (ColumnName, ColumnName)>,
}

impl PairProbes<'_> {
    pub(crate) fn left(&self, column: &ColumnName) -> Result<ColumnName, IrError> {
        Ok(self.slot(column)?.0.clone())
    }

    pub(crate) fn right(&self, column: &ColumnName) -> Result<ColumnName, IrError> {
        Ok(self.slot(column)?.1.clone())
    }

    pub(crate) fn into_probes(self, says: Message) -> Vec<Probe> {
        vec![
            Probe { rows: self.equal.into_plan(), says: says.clone() },
            Probe { rows: self.distinct.into_plan(), says },
        ]
    }

    fn slot(&self, column: &ColumnName) -> Result<&(ColumnName, ColumnName), IrError> {
        self.slots
            .get(column)
            .ok_or_else(|| IrError::UnknownColumn(ColumnRef::unqualified(column.clone())))
    }
}

pub(crate) fn two_rows<'c>(
    rows: Relation<'c>,
    broken: impl Fn(&Relation<'c>, &Relation<'c>) -> Result<TwoValued, IrError>,
) -> Result<PairProbes<'c>, IrError> {
    let columns: Vec<ColumnName> =
        rows.columns().columns.iter().map(|column| column.name.clone()).collect();
    let slots = columns
        .iter()
        .enumerate()
        .map(|(index, column)| (column.clone(), (left_slot(index), right_slot(index))))
        .collect();
    let equal = equal_rows(rows.clone(), &columns, &broken)?;
    let distinct = distinct_rows(rows, &columns, &broken)?;
    Ok(PairProbes { equal, distinct, slots })
}

// SQL tables are bags: two equal rows are two rows, so a row that breaks the rule with an equal
// copy of itself shows up only as a group of COUNT(*) > 1.
fn equal_rows<'c>(
    rows: Relation<'c>,
    columns: &[ColumnName],
    broken: &impl Fn(&Relation<'c>, &Relation<'c>) -> Result<TwoValued, IrError>,
) -> Result<Relation<'c>, IrError> {
    let copies = rows.fresh_name("copies");
    let groups = rows.group(columns, vec![(AggOp::count_star(), copies.clone())])?;
    let repeated = is_true(gt(groups.col(&copies)?, int(1)));
    let keep = all([repeated, broken(&groups, &groups)?]);
    let kept = groups.filter(keep)?;
    let items = paired_items(&kept, &kept, columns)?;
    kept.project(items)
}

// A SQL self-join pairs every row with itself; `IS DISTINCT FROM` on some column, where NULL
// matches NULL, keeps only pairs of two different rows.
fn distinct_rows<'c>(
    rows: Relation<'c>,
    columns: &[ColumnName],
    broken: &impl Fn(&Relation<'c>, &Relation<'c>) -> Result<TwoValued, IrError>,
) -> Result<Relation<'c>, IrError> {
    let left = rows.clone().rename(&RelationName::new("left"))?;
    let right = rows.rename(&RelationName::new("right"))?;
    let same_row = columns
        .iter()
        .map(|column| Ok(same(left.col(column)?, right.col(column)?)))
        .collect::<Result<Vec<_>, IrError>>()?;
    let on = all([not(all(same_row)), broken(&left, &right)?]);
    let items = paired_items(&left, &right, columns)?;
    left.join(JoinKind::Inner, right, on)?.project(items)
}

fn paired_items(
    left: &Relation<'_>,
    right: &Relation<'_>,
    columns: &[ColumnName],
) -> Result<Vec<(ScalarExpression, ColumnName)>, IrError> {
    let lefts =
        columns.iter().enumerate().map(|(index, column)| Ok((left.col(column)?, left_slot(index))));
    let rights = columns
        .iter()
        .enumerate()
        .map(|(index, column)| Ok((right.col(column)?, right_slot(index))));
    lefts.chain(rights).collect()
}

fn left_slot(index: usize) -> ColumnName {
    ColumnName::new(format!("a{index}"))
}

fn right_slot(index: usize) -> ColumnName {
    ColumnName::new(format!("b{index}"))
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{
        Catalog, Claim, ClaimLabel, ColumnName, ColumnRef, IrError, JoinKind, LawName, Message,
        Piece, RelationalExpression, SqlType, TableName, validate_claim, validate_plan,
    };

    use super::two_rows;
    use crate::relation::Relation;
    use crate::shared::logic::{TwoValued, is_true, lt};
    use crate::testing::public_catalog;

    fn name(text: &str) -> ColumnName {
        ColumnName::new(text)
    }

    fn scan<'c>(catalog: &'c Catalog, table: &str) -> Relation<'c> {
        Relation::from_table(catalog, &TableName::public(table)).unwrap()
    }

    fn below(column: &str) -> impl Fn(&Relation<'_>, &Relation<'_>) -> Result<TwoValued, IrError> {
        let column = name(column);
        move |a, b| Ok(is_true(lt(a.col(&column)?, b.col(&column)?)))
    }

    fn claim_of(catalog: &Catalog, rows: Relation<'_>, says: &[ColumnName]) -> Claim {
        let pairs = two_rows(rows, below("lo")).unwrap();
        let pieces = says.iter().map(|column| Piece::Value(pairs.left(column).unwrap()));
        let message = Message(pieces.collect());
        let label = ClaimLabel {
            law: LawName::new("pairs"),
            text: String::from("pairs"),
            part_of: None,
            on: None,
        };
        let claim = Claim { label, probes: pairs.into_probes(message) };
        assert_eq!(validate_claim(catalog, &claim), Ok(()));
        claim
    }

    fn output_names(catalog: &Catalog, plan: &RelationalExpression) -> Vec<String> {
        let output = validate_plan(catalog, plan).unwrap();
        output.columns.iter().map(|column| column.name.as_str().to_owned()).collect()
    }

    #[test]
    fn two_rows_separates_single_rows_duplicate_rows_and_distinct_rows() {
        let catalog = public_catalog(&[("t", &[("lo", SqlType::Int), ("hi", SqlType::Numeric)])]);
        let pairs = two_rows(scan(&catalog, "t"), below("lo")).unwrap();

        assert_eq!(pairs.left(&name("lo")), Ok(name("a0")));
        assert_eq!(pairs.right(&name("lo")), Ok(name("b0")));
        assert_eq!(pairs.left(&name("hi")), Ok(name("a1")));
        assert_eq!(pairs.right(&name("hi")), Ok(name("b1")));
        let unknown = IrError::UnknownColumn(ColumnRef::unqualified(name("zz")));
        assert_eq!(pairs.left(&name("zz")), Err(unknown.clone()));
        assert_eq!(pairs.right(&name("zz")), Err(unknown));

        let RelationalExpression::Project { input, .. } = pairs.equal.plan() else {
            panic!("the equal probe projects its slots: {:?}", pairs.equal.plan());
        };
        let RelationalExpression::Filter { input, predicate } = input.as_ref() else {
            panic!("the equal probe filters its groups: {input:?}");
        };
        assert!(matches!(input.as_ref(), RelationalExpression::Aggregate { .. }), "{input:?}");
        assert_eq!(
            predicate.to_string(),
            "(((copies > 1) IS NOT NULL) AND (copies > 1)) AND (((public.t.lo < public.t.lo) IS NOT NULL) AND (public.t.lo < public.t.lo))"
        );

        let RelationalExpression::Project { input, .. } = pairs.distinct.plan() else {
            panic!("the distinct probe projects its slots: {:?}", pairs.distinct.plan());
        };
        let RelationalExpression::Join { kind, on, .. } = input.as_ref() else {
            panic!("the distinct probe joins two copies: {input:?}");
        };
        assert_eq!(*kind, JoinKind::Inner);
        assert!(on.to_string().starts_with("(NOT ("), "{on}");
        assert!(on.to_string().contains("left.hi"), "{on}");

        let claim = claim_of(&catalog, scan(&catalog, "t"), &[name("lo"), name("hi")]);
        for probe in &claim.probes {
            assert_eq!(output_names(&catalog, &probe.rows), ["a0", "a1", "b0", "b1"]);
        }
    }

    #[test]
    fn two_rows_avoids_internal_column_name_collisions() {
        let names = ["copies", "copies_1", "a0", "b0", "left", "right", "lo"];
        let columns: Vec<(&str, SqlType)> = names.iter().map(|n| (*n, SqlType::Int)).collect();
        let catalog = public_catalog(&[("t", &columns)]);
        let all_columns: Vec<ColumnName> = names.iter().map(|n| name(n)).collect();

        let claim = claim_of(&catalog, scan(&catalog, "t"), &all_columns);

        let RelationalExpression::Project { input, .. } = &claim.probes[0].rows else {
            panic!("the equal probe projects its slots");
        };
        let RelationalExpression::Filter { predicate, .. } = input.as_ref() else {
            panic!("the equal probe filters its groups");
        };
        assert!(predicate.to_string().contains("copies_2 > 1"), "{predicate}");
        for probe in &claim.probes {
            assert_eq!(
                output_names(&catalog, &probe.rows),
                [
                    "a0", "a1", "a2", "a3", "a4", "a5", "a6", "b0", "b1", "b2", "b3", "b4", "b5",
                    "b6"
                ]
            );
        }
    }
}
