use sqlws_ir::{
    BinaryOp, ColumnName, ColumnRef, IrError, LawName, OutputSchema, RelationName,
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
        let scans = scans_of(plan, table);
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
        let kept = conjuncts(predicate)
            .into_iter()
            .filter(|conjunct| reads_only(&schema, conjunct, &scope))
            .map(|conjunct| on_input(input, conjunct))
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

fn scans_of(plan: &RelationalExpression, table: &TableName) -> usize {
    match plan {
        RelationalExpression::Scan { table: scanned, alias: _ } => usize::from(scanned == table),
        RelationalExpression::Filter { input, .. }
        | RelationalExpression::Project { input, .. }
        | RelationalExpression::Aggregate { input, .. }
        | RelationalExpression::Limit { input, .. }
        | RelationalExpression::Distinct { input }
        | RelationalExpression::Rename { input, .. } => scans_of(input, table),
        RelationalExpression::Join { left, right, .. } => {
            scans_of(left, table).saturating_add(scans_of(right, table))
        }
    }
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

// SQL WHERE keeps a row only when `a AND b` is TRUE, which holds exactly when both `a` and `b`
// are TRUE; an AND under OR or NOT does not split that way.
fn conjuncts(predicate: &ScalarExpression) -> Vec<&ScalarExpression> {
    match predicate {
        ScalarExpression::Binary { op: BinaryOp::And, left, right } => {
            let mut parts = conjuncts(left);
            parts.extend(conjuncts(right));
            parts
        }
        ScalarExpression::Binary { .. }
        | ScalarExpression::Column(_)
        | ScalarExpression::Literal(_)
        | ScalarExpression::Unary { .. } => vec![predicate],
    }
}

fn reads_only(schema: &OutputSchema, conjunct: &ScalarExpression, scope: &TableQualifier) -> bool {
    columns_read(conjunct).into_iter().all(|column| {
        schema.resolve(column).is_ok_and(|resolved| resolved.qualifier.as_ref() == Some(scope))
    })
}

fn columns_read(expression: &ScalarExpression) -> Vec<&ColumnRef> {
    match expression {
        ScalarExpression::Column(column) => vec![column],
        ScalarExpression::Literal(_) => Vec::new(),
        ScalarExpression::Unary { op: _, expr } => columns_read(expr),
        ScalarExpression::Binary { op: _, left, right } => {
            let mut columns = columns_read(left);
            columns.extend(columns_read(right));
            columns
        }
    }
}

fn on_input(
    input: &Relation<'_>,
    expression: &ScalarExpression,
) -> Result<ScalarExpression, IrError> {
    match expression {
        ScalarExpression::Column(column) => input.col(&column.column),
        ScalarExpression::Literal(literal) => Ok(ScalarExpression::Literal(literal.clone())),
        ScalarExpression::Unary { op, expr } => {
            Ok(ScalarExpression::Unary { op: *op, expr: Box::new(on_input(input, expr)?) })
        }
        ScalarExpression::Binary { op, left, right } => Ok(ScalarExpression::Binary {
            op: *op,
            left: Box::new(on_input(input, left)?),
            right: Box::new(on_input(input, right)?),
        }),
    }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{
        AggOp, AggregateExpression, BinaryOp, Catalog, CellValue, ColumnName, ColumnRef, JoinKind,
        LawName, Literal, ProjectionItem, RelationName, RelationalExpression, Row,
        ScalarExpression, SqlType, TableInstance, TableName, UnaryOp,
    };

    use super::Filtered;
    use crate::host::{Host, TableRef};
    use crate::law::{FilterRefusal, LawError};
    use crate::params::Form;
    use crate::relation::Relation;
    use crate::shared::logic::{all, is_true};
    use crate::site::Site;
    use crate::testing::{PublicHost, public_catalog};

    fn catalog() -> Catalog {
        public_catalog(&[
            (
                "transactions",
                &[("hash", SqlType::Text), ("block_hash", SqlType::Text), ("status", SqlType::Int)],
            ),
            ("blocks", &[("hash", SqlType::Text), ("number", SqlType::Int)]),
        ])
    }

    fn law() -> LawName {
        LawName::new("preserves_count")
    }

    fn transactions<'h>(host: &'h PublicHost<'_>) -> Relation<'h> {
        host.relation(&TableRef { schema: None, name: RelationName::new("transactions") }).unwrap()
    }

    fn bind(plan: RelationalExpression, form: Form, wanted: bool) -> Result<Filtered, LawError> {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = Relation::from_plan(&catalog, plan).unwrap();
        let site = Site { subject: &subject, host: &host, form };
        Filtered::bind(&law(), &site, &transactions(&host), wanted)
    }

    fn kept(plan: RelationalExpression) -> Filtered {
        bind(plan, Form::Law, true).unwrap()
    }

    fn applied(filtered: &Filtered) -> RelationalExpression {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        filtered.apply(transactions(&host)).unwrap().into_plan()
    }

    fn input_filtered_by(conditions: Vec<ScalarExpression>) -> RelationalExpression {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        transactions(&host).filter(all(conditions.into_iter().map(is_true))).unwrap().into_plan()
    }

    fn scan(table: &str, alias: Option<&str>) -> RelationalExpression {
        RelationalExpression::Scan {
            table: TableName::public(table),
            alias: alias.map(RelationName::new),
        }
    }

    fn column(scope: Option<&str>, name: &str) -> ScalarExpression {
        let name = ColumnName::new(name);
        ScalarExpression::Column(scope.map_or_else(
            || ColumnRef::unqualified(name.clone()),
            |scope| ColumnRef::qualified(RelationName::new(scope), name.clone()),
        ))
    }

    fn input_column(name: &str) -> ScalarExpression {
        ScalarExpression::Column(ColumnRef::qualified(
            TableName::public("transactions"),
            ColumnName::new(name),
        ))
    }

    fn int(value: i64) -> ScalarExpression {
        ScalarExpression::Literal(Literal::Int(value))
    }

    fn binary(op: BinaryOp, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
        ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
    }

    fn is_not_null(expr: ScalarExpression) -> ScalarExpression {
        ScalarExpression::Unary { op: UnaryOp::IsNotNull, expr: Box::new(expr) }
    }

    fn filter(input: RelationalExpression, predicate: ScalarExpression) -> RelationalExpression {
        RelationalExpression::Filter { input: Box::new(input), predicate }
    }

    fn project(
        input: RelationalExpression,
        items: &[(ScalarExpression, &str)],
    ) -> RelationalExpression {
        let items = items
            .iter()
            .map(|(expr, alias)| ProjectionItem {
                expr: expr.clone(),
                alias: ColumnName::new(*alias),
            })
            .collect();
        RelationalExpression::Project { input: Box::new(input), items }
    }

    fn select_hash(input: RelationalExpression, scope: Option<&str>) -> RelationalExpression {
        project(input, &[(column(scope, "hash"), "hash")])
    }

    fn transactions_join_blocks(kind: JoinKind) -> RelationalExpression {
        RelationalExpression::Join {
            kind,
            left: Box::new(scan("transactions", Some("t"))),
            right: Box::new(scan("blocks", Some("b"))),
            on: binary(BinaryOp::Eq, column(Some("t"), "block_hash"), column(Some("b"), "hash")),
        }
    }

    fn status_counts(input: RelationalExpression, scope: Option<&str>) -> RelationalExpression {
        let status = match scope {
            Some(alias) => {
                ColumnRef::qualified(RelationName::new(alias), ColumnName::new("status"))
            }
            None => {
                ColumnRef::qualified(TableName::public("transactions"), ColumnName::new("status"))
            }
        };
        let counted = RelationalExpression::Aggregate {
            input: Box::new(input),
            group_by: vec![status.clone()],
            aggregates: vec![AggregateExpression {
                op: AggOp::CountStar,
                alias: ColumnName::new("n"),
            }],
        };
        project(counted, &[(ScalarExpression::Column(status), "status"), (column(None, "n"), "n")])
    }

    fn where_status_is_one() -> RelationalExpression {
        let status_is_one = binary(BinaryOp::Eq, column(None, "status"), int(1));
        select_hash(filter(scan("transactions", None), status_is_one), None)
    }

    #[test]
    fn not_wanted_keeps_nothing() {
        let filtered = bind(where_status_is_one(), Form::Law, false).unwrap();

        assert!(!filtered.keeps_any());
        assert_eq!(filtered, Filtered::default());
    }

    #[test]
    fn refuses_an_axiom() {
        assert_eq!(
            bind(scan("blocks", None), Form::Axiom, true),
            Err(LawError::FilteredRefused { law: law(), reason: FilterRefusal::InAxiom })
        );
        assert_eq!(bind(scan("blocks", None), Form::Axiom, false), Ok(Filtered::default()));
    }

    #[test]
    fn refuses_a_query_that_reads_the_table_twice() {
        let self_join = RelationalExpression::Join {
            kind: JoinKind::Inner,
            left: Box::new(scan("transactions", Some("a"))),
            right: Box::new(scan("transactions", Some("b"))),
            on: binary(BinaryOp::Eq, column(Some("a"), "hash"), column(Some("b"), "hash")),
        };
        let refusal =
            FilterRefusal::ReadsTableTwice { table: TableName::public("transactions"), scans: 2 };

        let refused = bind(select_hash(self_join, Some("a")), Form::Law, true);

        assert_eq!(refused, Err(LawError::FilteredRefused { law: law(), reason: refusal.clone() }));
        assert_eq!(
            LawError::FilteredRefused { law: law(), reason: refusal }.to_string(),
            "`preserves_count`: `filtered = true` needs a query that reads `public.transactions` \
             once, and this query reads it 2 times"
        );
    }

    #[test]
    fn keeps_conditions_on_the_input_table_only() {
        let status_is_one = binary(BinaryOp::Eq, column(Some("t"), "status"), int(1));
        let number_is_positive = binary(BinaryOp::Gt, column(Some("b"), "number"), int(0));
        let block_hash_present = is_not_null(column(Some("t"), "block_hash"));
        let predicate = binary(
            BinaryOp::And,
            binary(BinaryOp::And, status_is_one, number_is_positive),
            block_hash_present,
        );
        let query =
            select_hash(filter(transactions_join_blocks(JoinKind::Inner), predicate), Some("t"));

        let filtered = kept(query);

        assert!(filtered.keeps_any());
        assert_eq!(
            applied(&filtered),
            input_filtered_by(vec![
                binary(BinaryOp::Eq, input_column("status"), int(1)),
                is_not_null(input_column("block_hash")),
            ])
        );
    }

    #[test]
    fn kept_conditions_resolve_unqualified_names() {
        let status_is_one = binary(BinaryOp::Eq, column(None, "status"), int(1));
        let number_is_positive = binary(BinaryOp::Gt, column(None, "number"), int(0));
        let predicate = binary(BinaryOp::And, status_is_one, number_is_positive);
        let query =
            select_hash(filter(transactions_join_blocks(JoinKind::Left), predicate), Some("t"));

        let filtered = kept(query);

        assert_eq!(
            applied(&filtered),
            input_filtered_by(vec![binary(BinaryOp::Eq, input_column("status"), int(1))])
        );
    }

    #[test]
    fn or_across_tables_is_not_split() {
        let status_is_one = binary(BinaryOp::Eq, column(Some("t"), "status"), int(1));
        let number_is_one = binary(BinaryOp::Eq, column(Some("b"), "number"), int(1));
        let predicate = binary(BinaryOp::Or, status_is_one, number_is_one);
        let query =
            select_hash(filter(transactions_join_blocks(JoinKind::Inner), predicate), Some("t"));

        assert!(!kept(query).keeps_any());
    }

    #[test]
    fn where_under_group_by_and_distinct_is_found() {
        let status_is_positive = binary(BinaryOp::Gt, column(None, "status"), int(0));
        let grouped = status_counts(filter(scan("transactions", None), status_is_positive), None);
        let query = RelationalExpression::Distinct { input: Box::new(grouped) };

        let filtered = kept(query);

        assert_eq!(
            applied(&filtered),
            input_filtered_by(vec![binary(BinaryOp::Gt, input_column("status"), int(0))])
        );
    }

    #[test]
    fn derived_table_with_the_same_alias_keeps_nothing() {
        let inner = status_counts(scan("transactions", Some("t")), Some("t"));
        let derived =
            RelationalExpression::Rename { input: Box::new(inner), alias: RelationName::new("t") };
        let status_is_one = binary(BinaryOp::Eq, column(Some("t"), "status"), int(1));
        let query = project(filter(derived, status_is_one), &[(column(Some("t"), "n"), "n")]);

        assert!(!kept(query).keeps_any());
    }

    #[test]
    fn constant_condition_is_kept() {
        let never = ScalarExpression::Literal(Literal::Bool(false));
        let query = select_hash(filter(scan("transactions", None), never.clone()), None);

        let filtered = kept(query);

        assert!(filtered.keeps_any());
        assert_eq!(applied(&filtered), input_filtered_by(vec![never]));
    }

    #[test]
    fn no_where_keeps_nothing() {
        assert!(!kept(select_hash(scan("transactions", None), None)).keeps_any());
    }

    #[test]
    fn a_where_away_from_the_input_table_keeps_nothing() {
        let number_is_positive = binary(BinaryOp::Gt, column(None, "number"), int(0));
        let query = select_hash(filter(scan("blocks", None), number_is_positive), None);

        assert!(!kept(query).keeps_any());
    }

    #[test]
    fn apply_without_kept_conditions_adds_no_node() {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let filtered = kept(select_hash(scan("transactions", None), None));

        let rows = filtered.apply(transactions(&host)).unwrap();

        assert_eq!(rows.plan(), transactions(&host).plan());
        assert_eq!(rows.table(), Some(&TableName::public("transactions")));
    }

    fn statuses(values: &[Option<i128>]) -> TableInstance {
        let rows = values
            .iter()
            .map(|status| Row {
                cells: vec![
                    CellValue::Text("h".to_owned()),
                    CellValue::Null,
                    status.map_or(CellValue::Null, CellValue::Int),
                ],
            })
            .collect();
        let columns = ["hash", "block_hash", "status"].map(ColumnName::new).to_vec();
        TableInstance { columns, rows }
    }

    #[test]
    fn keep_drops_null_and_false_rows() {
        let filtered = kept(where_status_is_one());
        let rows = statuses(&[Some(1), None, Some(0), Some(1)]);

        let kept_rows = filtered.keep(&rows).unwrap();

        assert_eq!(kept_rows, statuses(&[Some(1), Some(1)]));
        assert_eq!(filtered.keep(&statuses(&[])).unwrap(), statuses(&[]));
        assert_eq!(Filtered::default().keep(&rows).unwrap(), rows);
    }
}
