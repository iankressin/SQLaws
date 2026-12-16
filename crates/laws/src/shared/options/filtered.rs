use sqlws_ir::{
    ColumnName, IrError, LawName, OutputSchema, RelationName, RelationalExpression, Row,
    ScalarExpression, TableInstance, TableName, TableQualifier, validate_plan,
};

use crate::law::{FilterRefusal, LawError};
use crate::params::Form;
use crate::relation::Relation;
use crate::shared::eval::passes;
use crate::shared::logic::{all, is_true};
use crate::shared::world::WorldError;
use crate::site::Site;

#[derive(Debug, Clone, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Filtered {
    kept: Vec<ScalarExpression>,
}

impl Filtered {
    pub(crate) fn bind(
        law: &LawName,
        site: &Site<'_>,
        input: &Relation<'_>,
        wanted: bool,
    ) -> Result<Self, LawError> {
        if !wanted {
            return Ok(Self::default());
        }
        if site.form == Form::Axiom {
            return Err(refused(law, FilterRefusal::InAxiom));
        }
        let Some(table) = input.table() else {
            return Ok(Self::default());
        };
        let plan = site.subject.plan();
        let scans = plan.scanned_tables().into_iter().filter(|scanned| *scanned == table).count();
        if scans >= 2 {
            return Err(refused(
                law,
                FilterRefusal::ReadsTableTwice { table: table.clone(), scans },
            ));
        }
        let Some((rows, predicate)) = query_where(plan) else {
            return Ok(Self::default());
        };
        let Some(scope) = input_scope(rows, table) else {
            return Ok(Self::default());
        };
        let schema = validate_plan(site.subject.catalog(), rows)?;
        let kept = predicate
            .conjuncts()
            .into_iter()
            .filter(|conjunct| reads_only(&schema, conjunct, &scope))
            .map(|conjunct| conjunct.try_map_columns(&mut |column| input.col(&column.column)))
            .collect::<Result<Vec<_>, IrError>>()?;
        Ok(Self { kept })
    }

    pub(crate) const fn keeps_any(&self) -> bool {
        !self.kept.is_empty()
    }

    pub(crate) fn apply<'c>(&self, rows: Relation<'c>) -> Result<Relation<'c>, IrError> {
        if self.kept.is_empty() {
            return Ok(rows);
        }
        rows.filter(all(self.kept.iter().cloned().map(is_true)))
    }

    pub(crate) fn keep(&self, rows: &TableInstance) -> Result<TableInstance, WorldError> {
        if self.kept.is_empty() {
            return Ok(rows.clone());
        }
        let mut kept_rows = Vec::new();
        for row in &rows.rows {
            if self.passes_every(&rows.columns, row)? {
                kept_rows.push(row.clone());
            }
        }
        Ok(TableInstance { columns: rows.columns.clone(), rows: kept_rows })
    }

    fn passes_every(&self, columns: &[ColumnName], row: &Row) -> Result<bool, WorldError> {
        for condition in &self.kept {
            if !passes(condition, columns, row)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn refused(law: &LawName, reason: FilterRefusal) -> LawError {
    LawError::FilteredRefused { law: law.clone(), reason }
}

// SQL evaluates WHERE after FROM and before GROUP BY, SELECT, DISTINCT and LIMIT.
fn query_where(plan: &RelationalExpression) -> Option<(&RelationalExpression, &ScalarExpression)> {
    match plan {
        RelationalExpression::Limit { input, .. }
        | RelationalExpression::Distinct { input }
        | RelationalExpression::Project { input, .. }
        | RelationalExpression::Aggregate { input, .. } => query_where(input),
        RelationalExpression::Filter { input, predicate } => Some((input, predicate)),
        RelationalExpression::Scan { .. }
        | RelationalExpression::Join { .. }
        | RelationalExpression::Rename { .. } => None,
    }
}

fn input_scope(rows: &RelationalExpression, table: &TableName) -> Option<TableQualifier> {
    match rows {
        RelationalExpression::Scan { table: scanned, alias } if scanned == table => {
            Some(scan_scope(scanned, alias.as_ref()))
        }
        RelationalExpression::Join { left, right, .. } => {
            input_scope(left, table).or_else(|| input_scope(right, table))
        }
        RelationalExpression::Scan { .. }
        | RelationalExpression::Filter { .. }
        | RelationalExpression::Project { .. }
        | RelationalExpression::Aggregate { .. }
        | RelationalExpression::Limit { .. }
        | RelationalExpression::Distinct { .. }
        | RelationalExpression::Rename { .. } => None,
    }
}

// A FROM item with an alias is visible only by its alias; without one, by its table name.
fn scan_scope(table: &TableName, alias: Option<&RelationName>) -> TableQualifier {
    alias.map_or_else(|| table.qualifier(), |alias| TableQualifier::unqualified(alias.clone()))
}

fn reads_only(schema: &OutputSchema, conjunct: &ScalarExpression, scope: &TableQualifier) -> bool {
    conjunct.columns().into_iter().all(|column| {
        schema.resolve(column).is_ok_and(|resolved| resolved.qualifier.as_ref() == Some(scope))
    })
}

#[cfg(test)]
mod tests {
    use sqlws_ir::UnaryOp;
    use sqlws_ir::{AggOp, AggregateExpression, BinaryOp, Catalog, ColumnRef, JoinKind, Literal};

    use super::*;
    use crate::shared::logic::{eq, gt, int};
    use crate::testing::PublicHost;
    use crate::testing::fixtures::{schema_catalog, table_instance, table_relation};
    use crate::testing::plans::{binary, column, filter, project, qualified, scan, unary};

    fn catalog() -> Catalog {
        schema_catalog(&[
            "transactions: hash text, block_hash text, status int",
            "blocks: hash text, number int",
        ])
    }

    fn law() -> LawName {
        LawName::new("preserves_count")
    }

    fn bind(plan: RelationalExpression, form: Form, wanted: bool) -> Result<Filtered, LawError> {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = Relation::from_plan(&catalog, plan).unwrap();
        let site = Site { subject: &subject, host: &host, form };
        Filtered::bind(&law(), &site, &table_relation(&catalog, "transactions"), wanted)
    }

    fn input_filtered_by(conditions: Vec<ScalarExpression>) -> RelationalExpression {
        let catalog = catalog();
        let input = table_relation(&catalog, "transactions");
        if conditions.is_empty() {
            return input.into_plan();
        }
        input.filter(all(conditions.into_iter().map(is_true))).unwrap().into_plan()
    }

    fn input_column(name: &str) -> ScalarExpression {
        let table = TableName::public("transactions");
        ScalarExpression::Column(ColumnRef::qualified(table, ColumnName::new(name)))
    }

    fn select_hash(input: RelationalExpression, scope: Option<&str>) -> RelationalExpression {
        let hash = scope.map_or_else(|| column("hash"), |scope| qualified(scope, "hash"));
        project(input, &[(hash, "hash")])
    }

    fn where_on_join(kind: JoinKind, predicate: ScalarExpression) -> RelationalExpression {
        let join = RelationalExpression::Join {
            kind,
            left: Box::new(scan("transactions", Some("t"))),
            right: Box::new(scan("blocks", Some("b"))),
            on: eq(qualified("t", "block_hash"), qualified("b", "hash")),
        };
        select_hash(filter(join, predicate), Some("t"))
    }

    fn status_counts(input: RelationalExpression, scope: Option<&str>) -> RelationalExpression {
        let status = ColumnName::new("status");
        let status = match scope {
            Some(alias) => ColumnRef::qualified(RelationName::new(alias), status),
            None => ColumnRef::qualified(TableName::public("transactions"), status),
        };
        let count = AggregateExpression { op: AggOp::count_star(), alias: ColumnName::new("n") };
        let counted = RelationalExpression::Aggregate {
            input: Box::new(input),
            group_by: vec![status.clone()],
            aggregates: vec![count],
        };
        project(counted, &[(ScalarExpression::Column(status), "status"), (column("n"), "n")])
    }

    fn where_status_is_one() -> RelationalExpression {
        select_hash(filter(scan("transactions", None), eq(column("status"), int(1))), None)
    }

    #[test]
    fn binds_only_when_wanted_and_refuses_axioms_and_double_reads() {
        let refusal = |reason| Err(LawError::FilteredRefused { law: law(), reason });
        let reads_twice =
            FilterRefusal::ReadsTableTwice { table: TableName::public("transactions"), scans: 2 };
        let self_join = RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(scan("transactions", Some("a"))),
            right: Box::new(scan("transactions", Some("b"))),
            on: eq(qualified("a", "hash"), qualified("b", "hash")),
        };
        let cases = [
            (where_status_is_one(), Form::Law, false, Ok(Filtered::default())),
            (scan("blocks", None), Form::Axiom, true, refusal(FilterRefusal::InAxiom)),
            (scan("blocks", None), Form::Axiom, false, Ok(Filtered::default())),
            (select_hash(self_join, Some("a")), Form::Law, true, refusal(reads_twice.clone())),
        ];

        for (query, form, wanted, expected) in cases {
            let bound = bind(query, form, wanted);
            assert!(!bound.as_ref().is_ok_and(Filtered::keeps_any), "{bound:?}");
            assert_eq!(bound, expected);
        }
        assert_eq!(
            LawError::FilteredRefused { law: law(), reason: reads_twice }.to_string(),
            "`preserves_count`: `filtered = true` needs a query that reads `public.transactions` \
             once, and this query reads it 2 times"
        );
    }

    #[test]
    fn keeps_the_where_conditions_that_read_only_the_input_table() {
        let (t, b) = (|name| qualified("t", name), |name| qualified("b", name));
        let and = |left, right| binary(BinaryOp::And, left, right);
        let is_not_null = |expr| unary(UnaryOp::IsNotNull, expr);
        let never = ScalarExpression::Literal(Literal::Bool(false));
        let both = and(eq(t("status"), int(1)), gt(b("number"), int(0)));
        let both_and_present = and(both, is_not_null(t("block_hash")));
        let unqualified = and(eq(column("status"), int(1)), gt(column("number"), int(0)));
        let either = binary(BinaryOp::Or, eq(t("status"), int(1)), eq(b("number"), int(1)));
        let positive_status = filter(scan("transactions", None), gt(column("status"), int(0)));
        let grouped = Box::new(status_counts(positive_status, None));
        let derived = RelationalExpression::Rename {
            input: Box::new(status_counts(scan("transactions", Some("t")), Some("t"))),
            alias: RelationName::new("t"),
        };
        let input_is_one = || eq(input_column("status"), int(1));
        let present = is_not_null(input_column("block_hash"));
        let catalog = catalog();
        let cases = [
            (where_on_join(JoinKind::Inner, both_and_present), vec![input_is_one(), present]),
            (where_on_join(JoinKind::Left, unqualified), vec![input_is_one()]),
            (where_on_join(JoinKind::Inner, either), vec![]),
            (
                RelationalExpression::Distinct { input: grouped },
                vec![gt(input_column("status"), int(0))],
            ),
            (project(filter(derived, eq(t("status"), int(1))), &[(t("n"), "n")]), vec![]),
            (select_hash(filter(scan("transactions", None), never.clone()), None), vec![never]),
            (select_hash(scan("transactions", None), None), vec![]),
            (select_hash(filter(scan("blocks", None), gt(column("number"), int(0))), None), vec![]),
        ];

        for (query, expected) in cases {
            let filtered = bind(query, Form::Law, true).unwrap();
            let rows = filtered.apply(table_relation(&catalog, "transactions")).unwrap();
            assert_eq!(filtered.keeps_any(), !expected.is_empty(), "{expected:?}");
            if expected.is_empty() {
                assert_eq!(rows.table(), Some(&TableName::public("transactions")));
            }
            assert_eq!(rows.into_plan(), input_filtered_by(expected));
        }
    }

    #[test]
    fn keep_drops_null_and_false_rows() {
        let filtered = bind(where_status_is_one(), Form::Law, true).unwrap();
        let statuses = |rows| table_instance("hash block_hash status", rows);
        let rows = statuses("h NULL 1, h NULL NULL, h NULL 0, h NULL 1");

        assert_eq!(filtered.keep(&rows).unwrap(), statuses("h NULL 1, h NULL 1"));
        assert_eq!(filtered.keep(&statuses("")).unwrap(), statuses(""));
        assert_eq!(Filtered::default().keep(&rows).unwrap(), rows);
    }
}
