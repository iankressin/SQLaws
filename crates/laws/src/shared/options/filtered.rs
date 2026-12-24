use sqlws_ir::{
    ColumnName, IrError, LawName, OutputSchema, ParameterValues, RelationName,
    RelationalExpression, Row, ScalarExpression, TableInstance, TableName, TableQualifier,
    validate_plan,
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

/// The `WHERE` that `filtered = true` reads for an input.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum WhereOf {
    TopLevel,
    /// The `SELECT` whose `FROM` reads the input's table, at any depth.
    ReadingSelect,
}

impl Filtered {
    pub(crate) fn bind(
        law: &LawName,
        site: &Site<'_>,
        input: &Relation<'_>,
        wanted: Option<WhereOf>,
    ) -> Result<Self, LawError> {
        let Some(place) = wanted else {
            return Ok(Self::default());
        };
        if site.form == Form::Axiom {
            let reason = FilterRefusal::InAxiom;
            return Err(LawError::FilteredRefused { law: law.clone(), reason });
        }
        let Some(table) = input.table() else {
            return Ok(Self::default());
        };
        let plan = site.subject.plan();
        let scans = plan.scanned_tables().into_iter().filter(|scanned| *scanned == table).count();
        if scans >= 2 {
            let reason = FilterRefusal::ReadsTableTwice { table: table.clone(), scans };
            return Err(LawError::FilteredRefused { law: law.clone(), reason });
        }
        let found = match place {
            WhereOf::TopLevel => query_where(plan),
            WhereOf::ReadingSelect => reading_where(plan, table),
        };
        let Some((rows, predicate)) = found else {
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

    pub(crate) fn keep(
        &self,
        rows: &TableInstance,
        parameters: Option<&ParameterValues>,
    ) -> Result<TableInstance, WorldError> {
        let mut kept_rows = Vec::new();
        for row in &rows.rows {
            if self.passes_every(&rows.columns, row, parameters)? {
                kept_rows.push(row.clone());
            }
        }
        Ok(TableInstance { columns: rows.columns.clone(), rows: kept_rows })
    }

    fn passes_every(
        &self,
        columns: &[ColumnName],
        row: &Row,
        parameters: Option<&ParameterValues>,
    ) -> Result<bool, WorldError> {
        for condition in &self.kept {
            if !passes(condition, columns, row, parameters)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

// SQL: evaluates WHERE after FROM and before GROUP BY, SELECT, DISTINCT and LIMIT.
fn query_where(plan: &RelationalExpression) -> Option<(&RelationalExpression, &ScalarExpression)> {
    match plan {
        RelationalExpression::Limit { input, .. }
        | RelationalExpression::Distinct { input }
        | RelationalExpression::Project { input, .. }
        | RelationalExpression::Aggregate { input, .. } => query_where(input),
        // SQL: HAVING drops groups, not input rows.
        RelationalExpression::Filter { input, .. }
            if matches!(input.as_ref(), RelationalExpression::Aggregate { .. }) =>
        {
            query_where(input)
        }
        RelationalExpression::Filter { input, predicate } => Some((input, predicate)),
        // SQL: each input of UNION ALL has its own WHERE, so no condition holds for every row.
        RelationalExpression::UnionAll { .. }
        | RelationalExpression::Scan { .. }
        | RelationalExpression::Join { .. }
        | RelationalExpression::Rename { .. } => None,
    }
}

// SQL: the WHERE of a SELECT filters its FROM rows. HAVING and an outer SELECT filter other rows, so
// no table scan is directly below their conditions.
fn reading_where<'p>(
    plan: &'p RelationalExpression,
    table: &TableName,
) -> Option<(&'p RelationalExpression, &'p ScalarExpression)> {
    plan.nodes().into_iter().find_map(|node| {
        let RelationalExpression::Filter { input, predicate } = node else { return None };
        input_scope(input, table).map(|_| (input.as_ref(), predicate))
    })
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
        | RelationalExpression::UnionAll { .. }
        | RelationalExpression::Aggregate { .. }
        | RelationalExpression::Limit { .. }
        | RelationalExpression::Distinct { .. }
        | RelationalExpression::Rename { .. } => None,
    }
}

// SQL: A FROM item with an alias is visible only by its alias; without one, by its table name.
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
    use sqlws_ir::{
        AggOp, AggregateExpression, BinaryOp, Catalog, CellValue, ColumnRef, JoinKind, Literal,
    };

    use super::*;
    use crate::shared::logic::{eq, gt, int};
    use crate::testing::{
        PublicHost, binary, column, filter, law, project, qualified, scan, schema_catalog,
        table_instance, table_relation, unary,
    };

    fn catalog() -> Catalog {
        schema_catalog(&[
            "transactions: hash text, block_hash text, status int",
            "blocks: hash text, number int",
        ])
    }

    fn bind(plan: RelationalExpression, form: Form, wanted: bool) -> Result<Filtered, LawError> {
        bind_place(plan, form, wanted.then_some(WhereOf::TopLevel))
    }

    fn bind_place(
        plan: RelationalExpression,
        form: Form,
        place: Option<WhereOf>,
    ) -> Result<Filtered, LawError> {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = Relation::from_plan(&catalog, plan).unwrap();
        let site = Site { subject: &subject, host: &host, form };
        let input = table_relation(&catalog, "transactions");
        Filtered::bind(&law("preserves_count"), &site, &input, place)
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
        status_counts_having(input, scope, None)
    }

    fn status_counts_having(
        input: RelationalExpression,
        scope: Option<&str>,
        having: Option<ScalarExpression>,
    ) -> RelationalExpression {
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
        let groups = match having {
            Some(predicate) => filter(counted, predicate),
            None => counted,
        };
        project(groups, &[(ScalarExpression::Column(status), "status"), (column("n"), "n")])
    }

    fn where_status_is_one() -> RelationalExpression {
        select_hash(filter(scan("transactions", None), eq(column("status"), int(1))), None)
    }

    #[test]
    fn binds_only_when_wanted_and_refuses_axioms_and_double_reads() {
        let refusal =
            |reason| Err(LawError::FilteredRefused { law: law("preserves_count"), reason });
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
            (scan("blocks", None), Form::Axiom, false, Ok(Filtered::default())),
            (select_hash(self_join, Some("a")), Form::Law, true, refusal(reads_twice)),
        ];

        for (query, form, wanted, expected) in cases {
            let bound = bind(query, form, wanted);
            assert!(!bound.as_ref().is_ok_and(Filtered::keeps_any), "{bound:?}");
            assert_eq!(bound, expected);
        }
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
        let distinct = RelationalExpression::Distinct { input: grouped };
        let derived = RelationalExpression::Rename {
            input: Box::new(status_counts(scan("transactions", Some("t")), Some("t"))),
            alias: RelationName::new("t"),
        };
        let blocks = select_hash(scan("blocks", None), None);
        let union = RelationalExpression::UnionAll {
            left: Box::new(where_status_is_one()),
            right: Box::new(blocks),
        };
        let united = RelationalExpression::Rename {
            input: Box::new(union.clone()),
            alias: RelationName::new("u"),
        };
        let filtered_union = filter(united, is_not_null(qualified("u", "hash")));
        let input_is_one = || eq(input_column("status"), int(1));
        let present = is_not_null(input_column("block_hash"));
        let catalog = catalog();
        let cases = [
            (where_on_join(JoinKind::Inner, both_and_present), vec![input_is_one(), present]),
            (where_on_join(JoinKind::Left, unqualified), vec![input_is_one()]),
            (where_on_join(JoinKind::Inner, either), vec![]),
            (distinct, vec![gt(input_column("status"), int(0))]),
            (project(filter(derived, eq(t("status"), int(1))), &[(t("n"), "n")]), vec![]),
            (select_hash(filter(scan("transactions", None), never.clone()), None), vec![never]),
            (select_hash(scan("transactions", None), None), vec![]),
            (union, vec![]),
            (select_hash(filtered_union, Some("u")), vec![]),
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
    fn the_reading_select_keeps_its_own_where_at_any_depth() {
        let named = |plan, alias| RelationalExpression::Rename {
            input: Box::new(plan),
            alias: RelationName::new(alias),
        };
        let hashes = || select_hash(scan("transactions", None), None);
        let positive = || filter(scan("transactions", None), gt(column("status"), int(0)));
        let blocks =
            || select_hash(filter(scan("blocks", None), gt(column("number"), int(7))), None);
        let beside_blocks = |plan| {
            let on = eq(qualified("t", "hash"), qualified("b", "hash"));
            let join = RelationalExpression::Join {
                kind: JoinKind::Inner,
                left: Box::new(named(plan, "t")),
                right: Box::new(named(blocks(), "b")),
                on: on.clone(),
            };
            select_hash(filter(join, on), Some("t"))
        };
        let union = RelationalExpression::UnionAll {
            left: Box::new(blocks()),
            right: Box::new(select_hash(positive(), None)),
        };
        let outer_where = |plan| {
            let present = unary(UnaryOp::IsNotNull, qualified("t", "hash"));
            select_hash(filter(named(plan, "t"), present), Some("t"))
        };
        let having =
            |input, predicate| named(status_counts_having(input, None, Some(predicate)), "groups");
        let (status, number) = (qualified("t", "status"), qualified("b", "number"));
        let mixed = binary(BinaryOp::And, eq(status, int(1)), gt(number, int(0)));
        let is_positive = || vec![gt(input_column("status"), int(0))];
        let catalog = catalog();
        let cases = [
            (select_hash(positive(), None), is_positive()),
            (beside_blocks(select_hash(positive(), None)), is_positive()),
            (beside_blocks(outer_where(select_hash(positive(), None))), is_positive()),
            (beside_blocks(outer_where(hashes())), vec![]),
            (union, is_positive()),
            (having(positive(), gt(column("n"), int(1))), is_positive()),
            (having(scan("transactions", None), eq(column("status"), int(1))), vec![]),
            (where_on_join(JoinKind::Inner, mixed), vec![eq(input_column("status"), int(1))]),
            (blocks(), vec![]),
        ];

        for (query, expected) in cases {
            let filtered = bind_place(query, Form::Law, Some(WhereOf::ReadingSelect)).unwrap();
            let rows = filtered.apply(table_relation(&catalog, "transactions")).unwrap();
            assert_eq!(rows.into_plan(), input_filtered_by(expected));
        }
    }

    #[test]
    fn having_keeps_no_condition_and_leaves_where_in_place() {
        let where_positive = || filter(scan("transactions", None), gt(column("status"), int(0)));
        let repeated = || gt(column("n"), int(1));
        let status_is_one = || eq(column("status"), int(1));
        let positive = || vec![gt(input_column("status"), int(0))];
        let grouped = |input, having| status_counts_having(input, None, Some(having));
        let renamed = RelationalExpression::Rename {
            input: Box::new(grouped(where_positive(), repeated())),
            alias: RelationName::new("transactions"),
        };
        let from_cte = project(filter(renamed, status_is_one()), &[(column("n"), "n")]);
        let catalog = catalog();
        let cases = [
            (grouped(where_positive(), repeated()), positive()),
            (grouped(where_positive(), status_is_one()), positive()),
            (grouped(scan("transactions", None), repeated()), vec![]),
            (grouped(scan("transactions", None), status_is_one()), vec![]),
            (from_cte, vec![]),
        ];

        for (query, expected) in cases {
            let filtered = bind(query, Form::Law, true).unwrap();
            let rows = filtered.apply(table_relation(&catalog, "transactions")).unwrap();
            assert_eq!(rows.into_plan(), input_filtered_by(expected));
        }
    }

    #[test]
    fn keep_drops_null_and_false_rows() {
        let filtered = bind(where_status_is_one(), Form::Law, true).unwrap();
        let statuses = |rows| table_instance("hash block_hash status", rows);
        let rows = statuses("h NULL 1, h NULL NULL, h NULL 0, h NULL 1");

        assert_eq!(filtered.keep(&rows, None).unwrap(), statuses("h NULL 1, h NULL 1"));
        assert_eq!(filtered.keep(&statuses(""), None).unwrap(), statuses(""));
        assert_eq!(Filtered::default().keep(&rows, None).unwrap(), rows);
    }

    #[test]
    fn keep_reads_the_parameters_for_every_row() {
        let position = std::num::NonZeroUsize::MIN;
        let wanted = ScalarExpression::Parameter(sqlws_ir::Parameter {
            position,
            ty: sqlws_ir::SqlType::Int,
            nullable: true,
        });
        let query = filter(scan("transactions", None), eq(column("status"), wanted));
        let filtered = bind(select_hash(query, None), Form::Law, true).unwrap();
        let statuses = |rows| table_instance("hash block_hash status", rows);
        let rows = statuses("h NULL 1, h NULL 0, h NULL NULL, h NULL 1");
        let cases = [
            (CellValue::Int(1), "h NULL 1, h NULL 1"),
            (CellValue::Int(7), ""),
            (CellValue::Null, ""),
        ];

        for (value, kept) in cases {
            let parameters = ParameterValues::from([(position, value)]);
            assert_eq!(filtered.keep(&rows, Some(&parameters)), Ok(statuses(kept)));
        }
        assert_eq!(filtered.keep(&rows, None), Err(WorldError::MissingParameter(position)));
        assert_eq!(filtered.keep(&statuses(""), None), Ok(statuses("")));
    }
}
