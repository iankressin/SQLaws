use std::collections::BTreeSet;

use sqlparser::ast::{
    Cte, CteAsMaterialized, Expr, Ident, Join, JoinConstraint, JoinOperator, ObjectName, Query,
    Select, Spanned, TableAlias, TableAliasColumnDef, TableFactor, TableWithJoins, With,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    BinaryOp, ColumnName, ColumnType, IrError, JoinKind, RelationName, RelationalExpression,
    ScalarExpression, SqlType, TableQualifier, TypeContext,
};

use super::integer::Projection;
use super::output::{OutputNames, ProjectionMode};
use super::parse::QualifiedNameRole;
use super::rewrite::fold;
use super::scope::{
    BoundColumn, FromScope, JoinSide, JoinUsingError, ScopeOrigin, TableScope,
    resolve_unique_column,
};
use super::select::Clause;
use super::{Lowerer, Result};
use crate::dialects::Extension;
use crate::error::FrontendError;

pub(super) const FROM_CLAUSES: &[Clause<Select>] =
    &[("LATERAL VIEW", |select, _| select.lateral_views.first().map(Spanned::span))];

#[derive(Clone, Copy)]
struct UsingClause<'j> {
    cols: &'j [ObjectName],
    alias: Option<&'j Ident>,
    span: Span,
}

enum JoinCondition<'j> {
    On(&'j Expr),
    Using(UsingClause<'j>),
}

struct RelationAlias {
    name: RelationName,
    span: Span,
    columns: Vec<(ColumnName, Span)>,
}

struct FromItem {
    plan: RelationalExpression,
    table: TableScope,
    span: Span,
}

impl Lowerer<'_> {
    pub(super) fn lower_with(&self, with: &With, mode: ProjectionMode) -> Result<Self> {
        let With { with_token: _, recursive, cte_tables } = with;
        if *recursive {
            return Err(self.unsupported("WITH RECURSIVE", with.span()));
        }
        let mut scope = self.clone();
        let mut declared = BTreeSet::new();
        for cte in cte_tables {
            let Cte { alias, query, from, materialized, closing_paren_token: _ } = cte;
            if materialized.is_some() {
                self.require(
                    Extension::MaterializedCte,
                    "CTE materialization modifier",
                    query.span(),
                )?;
            }
            let alias = self.lower_table_alias(alias)?;
            // PostgreSQL: rejects a WITH clause that declares the same query name twice.
            if !declared.insert(alias.name.clone()) {
                let source = IrError::DuplicateTableScope(TableQualifier::unqualified(alias.name));
                return Err(self.ir_error(source, alias.span));
            }
            if let Some(from) = from {
                return Err(self.unsupported("CTE FROM clause", from.span));
            }
            // SQL: a non-recursive CTE sees outer CTEs and earlier siblings, never itself or later ones.
            let mut definition =
                scope.lower_projection(query, OutputNames { mode, listed: alias.columns.len() })?;
            // PostgreSQL: inlining a CTE can duplicate even an earlier CTE's choice of tied rows.
            let inlined = matches!(materialized, Some(CteAsMaterialized::NotMaterialized));
            if inlined && definition.ranking.is_some() {
                let construct = "NOT MATERIALIZED CTE with a row_number() column";
                return Err(self.unsupported(construct, query.span()));
            }
            if contains_limit(&definition.query.plan)
                && (inlined || !self.dialect.supports(Extension::MaterializedCte))
            {
                let construct = materialized.as_ref().map_or(
                    "inlined CTE depending on LIMIT",
                    |_| "NOT MATERIALIZED CTE depending on LIMIT",
                );
                return Err(self.unsupported(construct, query.span()));
            }
            self.reject_ranked_column_list(&alias, &definition)?;
            if !alias.columns.is_empty() {
                definition.label_every_output();
                self.rename_columns(&alias, definition.labels.iter_mut())?;
            }
            scope.ctes.insert(alias.name, definition);
        }
        Ok(scope)
    }

    pub(super) fn lower_from(
        &self,
        from: &[TableWithJoins],
        select_span: Span,
        mode: ProjectionMode,
    ) -> Result<(RelationalExpression, FromScope)> {
        let table_with_joins = match from {
            [] => return Err(self.unsupported("SELECT without FROM", select_span)),
            [single] => single,
            [_, second, ..] => {
                let construct = "comma-separated FROM (implicit cross join)";
                return Err(self.unsupported(construct, second.span()));
            }
        };
        self.lower_join_chain(table_with_joins, mode)
    }

    fn lower_join_chain(
        &self,
        table_with_joins: &TableWithJoins,
        mode: ProjectionMode,
    ) -> Result<(RelationalExpression, FromScope)> {
        let first = &table_with_joins.relation;
        let (mut plan, mut from_scope) =
            if let TableFactor::NestedJoin { table_with_joins: nested, alias: None } = first {
                self.lower_join_chain(nested, mode)?
            } else {
                let first = self.lower_table_factor(first, None, mode)?;
                (first.plan, FromScope::from_table(first.table))
            };
        for join in &table_with_joins.joins {
            let (kind, condition) = self.join_kind_and_constraint(join)?;
            let FromItem { plan: right, table: right_table, span } =
                self.lower_table_factor(&join.relation, Some(&from_scope), mode)?;
            if from_scope.ranking().or(right_table.ranking.as_ref()).is_some() {
                let construct = "JOIN on a query with a row_number() column";
                return Err(self.unsupported(construct, join.span()));
            }
            if from_scope.has_scope(&right_table.scope_name) {
                let source = IrError::DuplicateTableScope(right_table.scope_name);
                return Err(self.ir_error(source, span));
            }
            let (on, next_scope) = match condition {
                JoinCondition::On(on_expr) => {
                    self.expect_type(on_expr, SqlType::Bool)?;
                    let combined = from_scope.extend_on(right_table);
                    let scope = self.join_scope(&plan, &right);
                    (self.lower_local_expr(on_expr, &scope, &combined, None)?, combined)
                }
                JoinCondition::Using(using) => {
                    self.require(Extension::JoinUsing, "JOIN USING", using.span)?;
                    self.lower_join_using(from_scope, right_table, using, kind)?
                }
            };
            from_scope = next_scope;
            plan = join_plan(kind, plan, right, on);
        }
        Ok((plan, from_scope))
    }

    fn lower_join_using(
        &self,
        left_scope: FromScope,
        right_table: TableScope,
        using: UsingClause<'_>,
        kind: JoinKind,
    ) -> Result<(ScalarExpression, FromScope)> {
        if let Some(ident) = using.alias {
            self.check_alias_name(ident)?;
            let qualifier = TableQualifier::unqualified(self.relation_name(ident));
            let taken = left_scope.has_scope(&qualifier)
                || right_table.scope_name.conflicts_with(&qualifier);
            if taken {
                return Err(self.ir_error(IrError::DuplicateTableScope(qualifier), ident.span));
            }
        }
        let mut seen = BTreeSet::new();
        let mut merged = Vec::with_capacity(using.cols.len());
        let mut equalities = Vec::with_capacity(using.cols.len());
        for col in using.cols {
            let ident = self.single_ident(col, "qualified column name in JOIN USING")?;
            let name = ColumnName::new(self.dialect.normalize(ident));
            if !seen.insert(name.clone()) {
                let source = JoinUsingError::DuplicateColumn(name);
                return Err(self.join_using_error(source, ident.span));
            }
            let (bound, eq) =
                self.lower_using_column(&left_scope, &right_table, kind, (name, ident.span))?;
            equalities.push(eq);
            merged.push(bound);
        }
        let on = fold(BinaryOp::And, equalities)
            .ok_or_else(|| self.unsupported("empty JOIN USING column list", using.span))?;
        let next_scope = left_scope.extend_using(
            right_table,
            merged,
            using.alias.map(|alias| self.relation_name(alias)),
        );
        Ok((on, next_scope))
    }

    fn lower_using_column(
        &self,
        left_scope: &FromScope,
        right_table: &TableScope,
        kind: JoinKind,
        (name, span): (ColumnName, Span),
    ) -> Result<(BoundColumn, ScalarExpression)> {
        let left = resolve_unique_column(left_scope.visible(), &name, JoinSide::Left)
            .map_err(|source| self.join_using_error(source, span))?;
        let right = resolve_unique_column(&right_table.columns, &name, JoinSide::Right)
            .map_err(|source| self.join_using_error(source, span))?;
        if left.ty.sql != right.ty.sql {
            let source = IrError::TypeMismatch {
                expected: left.ty.sql,
                actual: right.ty.sql,
                context: TypeContext::EqualityComparison,
            };
            return Err(self.ir_error(source, span));
        }
        let [left_column, right_column] =
            [left, right].map(|bound| ScalarExpression::Column(bound.target.clone()));
        let eq = ScalarExpression::binary(BinaryOp::Eq, left_column, right_column);
        // PostgreSQL: prefers an unmodified input for INNER JOIN USING. Equal numerics
        // can have different display scales, which changes the rounding of AVG.
        let typmod = left.ty.typmod.filter(|m| Some(*m) == right.ty.typmod);
        let prefer_right =
            kind == JoinKind::Inner && left.ty.typmod.is_some() && right.ty.typmod.is_none();
        let source = if prefer_right { right } else { left };
        let ty = ColumnType { typmod, ..left.ty };
        Ok((
            BoundColumn {
                name,
                target: source.target.clone(),
                ty,
                merged: true,
                integer: left.integer.max(right.integer),
            },
            eq,
        ))
    }

    fn join_kind_and_constraint<'j>(
        &self,
        join: &'j Join,
    ) -> Result<(JoinKind, JoinCondition<'j>)> {
        let join_span = join.span();
        if join.global {
            return Err(self.unsupported("GLOBAL JOIN", join_span));
        }
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let (kind, constraint) = match &join.join_operator {
            JoinOperator::Join(constraint) | JoinOperator::Inner(constraint) => {
                (JoinKind::Inner, constraint)
            }
            JoinOperator::Left(constraint) | JoinOperator::LeftOuter(constraint) => {
                (JoinKind::Left, constraint)
            }
            _ => {
                let construct =
                    "unsupported JOIN type (only INNER JOIN and LEFT JOIN are supported)";
                return Err(self.unsupported_or(construct, join.join_operator.span(), join_span));
            }
        };
        let (cols, alias) = match constraint {
            JoinConstraint::On(expr) => return Ok((kind, JoinCondition::On(expr))),
            JoinConstraint::Using(cols) => (cols, None),
            JoinConstraint::UsingAlias(cols, alias) => (cols, Some(alias)),
            JoinConstraint::Natural => {
                return Err(self.unsupported_or("NATURAL JOIN", constraint.span(), join_span));
            }
            JoinConstraint::None => {
                return Err(self.unsupported("JOIN without ON or USING clause", join_span));
            }
        };
        Ok((kind, JoinCondition::Using(UsingClause { cols, alias, span: constraint.span() })))
    }

    fn lower_table_factor(
        &self,
        factor: &TableFactor,
        siblings: Option<&FromScope>,
        mode: ProjectionMode,
    ) -> Result<FromItem> {
        let factor_span = factor.span();
        if let TableFactor::Derived { lateral, subquery, alias, sample } = factor {
            let span = subquery.span();
            self.require(Extension::DerivedTables, "subquery in FROM", span)?;
            let clauses = [
                (lateral.then_some(span), "LATERAL subquery"),
                (sample.is_some().then_some(span), "TABLESAMPLE"),
            ];
            self.reject_clauses(span, clauses)?;
            return self.lower_derived_table(subquery, alias.as_ref(), siblings, mode);
        }
        let TableFactor::Table {
            name,
            alias,
            args,
            with_hints,
            version,
            with_ordinality,
            partitions,
            json_path,
            sample,
            index_directives,
            inheritance,
        } = factor
        else {
            return Err(self.unsupported("non-table FROM item", factor_span));
        };
        let clauses = [
            (args.is_some().then_some(factor_span), "table-valued function"),
            ((!with_hints.is_empty()).then_some(factor_span), "table hints"),
            (version.is_some().then_some(factor_span), "table version"),
            ((*with_ordinality).then_some(factor_span), "WITH ORDINALITY"),
            ((!partitions.is_empty()).then_some(factor_span), "table partitions"),
            (json_path.is_some().then_some(factor_span), "table JSON path"),
            (sample.is_some().then_some(factor_span), "TABLESAMPLE"),
            ((!index_directives.is_empty()).then_some(factor_span), "index directives"),
            (inheritance.is_some().then_some(factor_span), "table inheritance modifier"),
        ];
        self.reject_clauses(factor_span, clauses)?;

        let qualifier = self.table_qualifier(name, QualifiedNameRole::TABLE)?;
        let name_span = name.span();
        let alias = alias.as_ref().map(|alias| self.lower_table_alias(alias)).transpose()?;
        let written_parts = if alias.is_some() { 1 } else { name.0.len() };
        let alias_name = alias.as_ref().map(|alias| alias.name.clone());
        let (plan, mut table) =
            self.resolve_table_relation(&qualifier, alias_name, name_span, written_parts)?;
        let Some(alias) = alias else { return Ok(FromItem { plan, table, span: name_span }) };
        self.rename_columns(&alias, table.columns.iter_mut().map(|column| &mut column.name))?;
        Ok(FromItem { plan, table, span: alias.span })
    }

    fn lower_derived_table(
        &self,
        query: &Query,
        alias: Option<&TableAlias>,
        siblings: Option<&FromScope>,
        mode: ProjectionMode,
    ) -> Result<FromItem> {
        let alias = alias.map(|alias| self.lower_table_alias(alias)).transpose()?;
        let listed = alias.as_ref().map_or(0, |alias| alias.columns.len());
        let mut body = self.clone();
        body.siblings.extend(siblings.cloned());
        let rows = body.lower_projection(query, OutputNames { mode, listed })?;
        let Some(alias) = alias else {
            let span = query.span();
            let name = self.subquery_name(span)?;
            let (plan, table) = renamed_query(&rows, name, ScopeOrigin::UnnamedQuery);
            return Ok(FromItem { plan, table, span });
        };
        self.reject_ranked_column_list(&alias, &rows)?;
        let (plan, mut table) = renamed_query(&rows, alias.name.clone(), ScopeOrigin::Query);
        self.rename_columns(&alias, table.columns.iter_mut().map(|column| &mut column.name))?;
        Ok(FromItem { plan, table, span: alias.span })
    }

    fn subquery_name(&self, span: Span) -> Result<RelationName> {
        let unknown = || self.unsupported("subquery in FROM without an alias", span);
        let mut name = format!("__sqlws_subquery_{}", self.span(span).ok_or_else(unknown)?.offset);
        let sql = self.sql.to_ascii_lowercase();
        while sql.contains(&name) {
            name.push('_');
        }
        Ok(RelationName::new(name))
    }

    fn resolve_table_relation(
        &self,
        qualifier: &TableQualifier,
        alias_name: Option<RelationName>,
        table_span: Span,
        written_parts: usize,
    ) -> Result<(RelationalExpression, TableScope)> {
        // PostgreSQL: an unqualified FROM name binds to an in-scope CTE before searching `search_path`;
        // a schema-qualified `s.t` bypasses CTEs and reads the base table directly.
        if qualifier.schema().is_none()
            && let Some(cte) = self.ctes.get(qualifier.name())
        {
            let name = alias_name.unwrap_or_else(|| qualifier.name().clone());
            return Ok(renamed_query(cte, name, ScopeOrigin::Query));
        }
        let table = self
            .session
            .resolve_table(self.catalog, qualifier)
            .map_err(|source| self.ir_error(source, table_span))?;
        let scope_name = alias_name
            .as_ref()
            .map_or_else(|| table.qualifier(), |alias| TableQualifier::unqualified(alias.clone()));
        let plan = RelationalExpression::Scan { table, alias: alias_name };
        let schema = self.plan_schema(&plan, table_span)?;
        Ok((
            plan,
            TableScope::from_schema(
                scope_name,
                &schema,
                ScopeOrigin::Table { hidden: self.dialect.hidden_columns(), written_parts },
            ),
        ))
    }

    fn lower_table_alias(&self, table_alias: &TableAlias) -> Result<RelationAlias> {
        let TableAlias { explicit: _, name, columns, at } = table_alias;
        self.check_alias_name(name)?;
        let alias_span = table_alias.span();
        if !columns.is_empty() {
            self.require(Extension::ColumnAliasLists, "column alias list", alias_span)?;
        }
        self.reject_clauses(alias_span, [(at.is_some().then_some(alias_span), "table AT alias")])?;
        let column = |TableAliasColumnDef { name, data_type }: &TableAliasColumnDef| {
            if data_type.is_some() {
                return Err(self.unsupported("typed column alias", name.span));
            }
            if self.dialect.reserved(name) {
                let construct = "unquoted reserved word in column alias";
                return Err(self.unsupported(construct, name.span));
            }
            Ok((ColumnName::new(self.dialect.normalize(name)), name.span))
        };
        let columns = columns.iter().map(column).collect::<Result<_>>()?;
        Ok(RelationAlias { name: self.relation_name(name), span: name.span, columns })
    }

    // PostgreSQL: a column alias list renames the first columns in order. A shorter list leaves
    // the other names unchanged and a longer one is an error.
    fn rename_columns<'c>(
        &self,
        alias: &RelationAlias,
        columns: impl ExactSizeIterator<Item = &'c mut ColumnName>,
    ) -> Result<()> {
        let available = columns.len();
        if let Some([(_, first), rest @ ..]) = alias.columns.get(available..) {
            let span = rest.iter().fold(*first, |span, (_, next)| span.union(next));
            return Err(FrontendError::ColumnAliasCount {
                relation: alias.name.clone(),
                available,
                specified: alias.columns.len(),
                span: self.span(span),
            });
        }
        for (column, (name, _)) in columns.zip(&alias.columns) {
            column.clone_from(name);
        }
        Ok(())
    }

    fn reject_ranked_column_list(&self, alias: &RelationAlias, rows: &Projection) -> Result<()> {
        if let (Some((_, span)), Some(_)) = (alias.columns.first(), &rows.ranking) {
            let construct = "column alias list on a query with a row_number() column";
            return Err(self.unsupported(construct, *span));
        }
        Ok(())
    }

    fn check_alias_name(&self, name: &Ident) -> Result<()> {
        if self.dialect.reserved(name) {
            return Err(self.unsupported("unquoted reserved word in table alias", name.span));
        }
        Ok(())
    }
}

/// The rows and columns that a FROM clause sees when it reads `rows` as `name`.
fn renamed_query(
    rows: &Projection,
    name: RelationName,
    origin: ScopeOrigin,
) -> (RelationalExpression, TableScope) {
    let plan = RelationalExpression::Rename {
        input: Box::new(rows.query.plan.clone()),
        alias: name.clone(),
    };
    let scope_name = TableQualifier::unqualified(name);
    let mut table = TableScope::from_schema(scope_name, &rows.query.output_schema, origin);
    for (column, label) in table.columns.iter_mut().zip(&rows.labels) {
        column.name = label.clone();
    }
    for (column, ty) in table.columns.iter_mut().zip(&rows.types) {
        column.integer = ty.integer;
    }
    table.ranking.clone_from(&rows.ranking);
    (plan, table)
}

pub(super) fn join_plan(
    kind: JoinKind,
    left: RelationalExpression,
    right: RelationalExpression,
    on: ScalarExpression,
) -> RelationalExpression {
    RelationalExpression::Join { kind, left: Box::new(left), right: Box::new(right), on }
}

pub(super) fn contains_limit(plan: &RelationalExpression) -> bool {
    plan.nodes().into_iter().any(|node| matches!(node, RelationalExpression::Limit { .. }))
}
