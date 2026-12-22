use std::collections::{BTreeMap, BTreeSet};

use sqlparser::ast::{
    Cte, CteAsMaterialized, Expr, Ident, Join, JoinConstraint, JoinOperator, ObjectName, Select,
    Spanned, TableAlias, TableFactor, TableWithJoins, With,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    BinaryOp, ColumnName, ColumnRef, ColumnType, IrError, JoinKind, Literal, OutputSchema,
    ProjectionItem, RelationName, RelationalExpression, ScalarExpression, SqlType, TableQualifier,
    TypeContext,
};

use super::output::ProjectionMode;
use super::parse::QualifiedNameRole;
use super::rewrite::fold;
use super::scope::{
    BoundColumn, ColumnForm, FromScope, JoinSide, JoinUsingError, ScopeOrigin, TableScope,
    resolve_unique_column,
};
use super::select::Clause;
use super::{Lowerer, Result};
use crate::dialects::Extension;

pub(super) const FROM_CLAUSES: &[Clause<Select>] =
    &[("LATERAL VIEW", |select, _| select.lateral_views.first().map(Spanned::span))];

#[derive(Clone, Copy)]
struct UsingClause<'j> {
    cols: &'j [ObjectName],
    alias: Option<&'j Ident>,
    span: Span,
}

enum JoinCondition<'j> {
    Always,
    On(&'j Expr),
    Using(UsingClause<'j>),
    Natural(Span),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum JoinForm {
    Inner,
    Left,
    Right,
    Full,
}

impl JoinForm {
    fn plan(
        self,
        left: RelationalExpression,
        right: RelationalExpression,
        on: ScalarExpression,
    ) -> RelationalExpression {
        match self {
            Self::Inner => join_plan(JoinKind::Inner, left, right, on),
            Self::Left => join_plan(JoinKind::Left, left, right, on),
            // SQL: RIGHT JOIN is the LEFT JOIN of the swapped sides. Only the column order differs,
            // and that comes from the FROM scope.
            Self::Right => join_plan(JoinKind::Left, right, left, on),
            Self::Full => join_plan(JoinKind::Full, left, right, on),
        }
    }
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
            let (name, name_span) = self.lower_table_alias(alias)?;
            // PostgreSQL: rejects a WITH clause that declares the same query name twice.
            if !declared.insert(name.clone()) {
                let source = IrError::DuplicateTableScope(TableQualifier::unqualified(name));
                return Err(self.ir_error(source, name_span));
            }
            if let Some(from) = from {
                return Err(self.unsupported("CTE FROM clause", from.span));
            }
            // SQL: a non-recursive CTE sees outer CTEs and earlier siblings, never itself or later ones.
            let definition = scope.lower_projection(query, mode)?;
            // PostgreSQL: inlining a CTE can duplicate even an earlier CTE's choice of tied rows.
            if contains_limit(&definition.query.plan)
                && (matches!(materialized, Some(CteAsMaterialized::NotMaterialized))
                    || !self.dialect.supports(Extension::MaterializedCte))
            {
                let construct = materialized.as_ref().map_or(
                    "inlined CTE depending on LIMIT",
                    |_| "NOT MATERIALIZED CTE depending on LIMIT",
                );
                return Err(self.unsupported(construct, query.span()));
            }
            scope.ctes.insert(name, definition);
        }
        Ok(scope)
    }

    pub(super) fn lower_from(
        &self,
        from: &[TableWithJoins],
        select_span: Span,
    ) -> Result<(RelationalExpression, FromScope)> {
        let Some((first, rest)) = from.split_first() else {
            return Err(self.unsupported("SELECT without FROM", select_span));
        };
        if let Some(second) = rest.first()
            && !self.dialect.supports(Extension::JoinForms)
        {
            let construct = "comma-separated FROM (implicit cross join)";
            return Err(self.unsupported(construct, second.span()));
        }
        let (mut plan, mut from_scope) = self.lower_join_chain(first, &FromScope::default())?;
        for item in rest {
            // SQL: JOIN binds tighter than a comma, so ON and USING see only their own item.
            let (right, right_scope) = self.lower_join_chain(item, &from_scope)?;
            plan = join_plan(JoinKind::Inner, plan, right, always());
            from_scope = from_scope.extend_list(right_scope);
        }
        Ok((plan, from_scope))
    }

    fn lower_join_chain(
        &self,
        table_with_joins: &TableWithJoins,
        earlier: &FromScope,
    ) -> Result<(RelationalExpression, FromScope)> {
        let first = &table_with_joins.relation;
        let (mut plan, mut from_scope) =
            if let TableFactor::NestedJoin { table_with_joins: nested, alias: None } = first {
                self.lower_join_chain(nested, earlier)?
            } else {
                let (plan, table, scope_span) = self.lower_table_factor(first)?;
                self.require_new_scope(&table.scope_name, [earlier], scope_span)?;
                (plan, FromScope::from_table(table))
            };
        for join in &table_with_joins.joins {
            let (form, condition) = self.join_form_and_condition(join)?;
            let (right, right_table, scope_span) = self.lower_table_factor(&join.relation)?;
            self.require_new_scope(&right_table.scope_name, [earlier, &from_scope], scope_span)?;
            let (on, next_scope) = match condition {
                JoinCondition::Always => (always(), from_scope.extend_on(right_table)),
                JoinCondition::On(on_expr) => {
                    let combined = from_scope.extend_on(right_table);
                    (self.lower_join_on(on_expr, form, (&plan, &right), &combined)?, combined)
                }
                JoinCondition::Using(using) => {
                    self.require(Extension::JoinUsing, "JOIN USING", using.span)?;
                    self.lower_join_using((from_scope, right_table), form, using, earlier)?
                }
                JoinCondition::Natural(span) => {
                    let shared = from_scope.shared_names(&right_table).into_iter();
                    let names = shared.map(|name| Ok((name, span)));
                    self.merge_columns((from_scope, right_table), form, names, None)?
                }
            };
            from_scope = next_scope;
            plan = form.plan(plan, right, on);
        }
        Ok((plan, from_scope))
    }

    fn lower_join_on(
        &self,
        on_expr: &Expr,
        form: JoinForm,
        (left, right): (&RelationalExpression, &RelationalExpression),
        combined: &FromScope,
    ) -> Result<ScalarExpression> {
        self.expect_type(on_expr, SqlType::Bool)?;
        let scope = self.join_scope(left, right);
        let on = self.lower_local_expr(on_expr, &scope, combined, None)?;
        if form == JoinForm::Full {
            let left_width = self.static_scope(left).columns.len();
            self.require_full_join_equality(&on, &scope, left_width, on_expr.span())?;
        }
        Ok(on)
    }

    // PostgreSQL: runs a FULL JOIN only as a merge or hash join, so its condition has to be a
    // constant or equate a value of the left side with a value of the right side.
    fn require_full_join_equality(
        &self,
        on: &ScalarExpression,
        scope: &OutputSchema,
        left_width: usize,
        span: Span,
    ) -> Result<()> {
        if on.columns().into_iter().any(|column| scope.position(column).is_err()) {
            return Ok(());
        }
        let side = |expr: &ScalarExpression| {
            let position = |column| scope.position(column).ok();
            let mut lefts =
                expr.columns().into_iter().filter_map(position).map(|index| index < left_width);
            let first = lefts.next()?;
            lefts.all(|left| left == first).then_some(first)
        };
        let equates_sides = |conjunct: &ScalarExpression| {
            let ScalarExpression::Binary { op: BinaryOp::Eq, left, right } = conjunct else {
                return false;
            };
            side(left).zip(side(right)).is_some_and(|(left, right)| left != right)
        };
        let constant = !on.nodes().into_iter().any(|node| {
            matches!(node, ScalarExpression::Column(_) | ScalarExpression::Parameter(_))
        });
        if constant || on.conjuncts().into_iter().any(equates_sides) {
            return Ok(());
        }
        Err(self.unsupported("FULL JOIN condition without an equality between its two sides", span))
    }

    /// Projects each merged column that needs a computation, and every input column, under a
    /// plain name of its own. The scope is unchanged if it has no such merged column.
    // PostgreSQL: GROUP BY, DISTINCT and ORDER BY treat the merged column of a FULL JOIN as one
    // column, distinct from both inputs and from a COALESCE over them.
    pub(super) fn project_computed(
        &self,
        input: RelationalExpression,
        scope: FromScope,
        span: Span,
    ) -> Result<(RelationalExpression, FromScope)> {
        let computed = scope.computed();
        if computed.is_empty() {
            return Ok((input, scope));
        }
        let schema = self.plan_schema(&input, span)?;
        let sources = schema.columns.into_iter().map(|column| {
            let source = ColumnRef { table: column.qualifier, column: column.name };
            (ColumnName::new(source.to_string()), ScalarExpression::Column(source))
        });
        let mut targets = BTreeMap::new();
        let mut items: Vec<ProjectionItem> = Vec::new();
        for (mut alias, expr) in computed.into_iter().chain(sources) {
            while items.iter().any(|item| item.alias == alias) {
                alias = ColumnName::new(format!("{alias}_"));
            }
            targets.insert(expr.clone(), ColumnRef::unqualified(alias.clone()));
            items.push(ProjectionItem { expr, alias });
        }
        let plan = RelationalExpression::Project { input: Box::new(input), items };
        Ok((plan, scope.retarget(&targets)))
    }

    fn require_new_scope<const N: usize>(
        &self,
        name: &TableQualifier,
        scopes: [&FromScope; N],
        span: Span,
    ) -> Result<()> {
        if scopes.iter().any(|scope| scope.has_scope(name)) {
            return Err(self.ir_error(IrError::DuplicateTableScope(name.clone()), span));
        }
        Ok(())
    }

    fn lower_join_using(
        &self,
        (left_scope, right_table): (FromScope, TableScope),
        form: JoinForm,
        using: UsingClause<'_>,
        earlier: &FromScope,
    ) -> Result<(ScalarExpression, FromScope)> {
        if let Some(ident) = using.alias {
            self.check_alias_name(ident)?;
            let qualifier = TableQualifier::unqualified(self.relation_name(ident));
            self.require_new_scope(&qualifier, [earlier, &left_scope], ident.span)?;
            if right_table.scope_name.conflicts_with(&qualifier) {
                return Err(self.ir_error(IrError::DuplicateTableScope(qualifier), ident.span));
            }
        }
        if using.cols.is_empty() {
            return Err(self.unsupported("empty JOIN USING column list", using.span));
        }
        let names = using.cols.iter().map(|col| {
            let ident = self.single_ident(col, "qualified column name in JOIN USING")?;
            Ok((ColumnName::new(self.dialect.normalize(ident)), ident.span))
        });
        let alias = using.alias.map(|alias| self.relation_name(alias));
        self.merge_columns((left_scope, right_table), form, names, alias)
    }

    fn merge_columns(
        &self,
        (left_scope, right_table): (FromScope, TableScope),
        form: JoinForm,
        names: impl Iterator<Item = Result<(ColumnName, Span)>>,
        alias: Option<RelationName>,
    ) -> Result<(ScalarExpression, FromScope)> {
        let mut seen = BTreeSet::new();
        let mut merged = Vec::new();
        let mut equalities = Vec::new();
        for entry in names {
            let (name, span) = entry?;
            if !seen.insert(name.clone()) {
                return Err(self.join_using_error(JoinUsingError::DuplicateColumn(name), span));
            }
            let (bound, eq) =
                self.lower_using_column(&left_scope, &right_table, form, (name, span))?;
            equalities.push(eq);
            merged.push(bound);
        }
        // PostgreSQL: NATURAL JOIN without a shared column name matches every pair of rows.
        let on = fold(BinaryOp::And, equalities).unwrap_or_else(always);
        Ok((on, left_scope.extend_using(right_table, merged, alias)))
    }

    fn lower_using_column(
        &self,
        left_scope: &FromScope,
        right_table: &TableScope,
        form: JoinForm,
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
        let [left_target, right_target] = [left, right].map(|bound| bound.target.clone());
        let typmod = left.ty.typmod.filter(|m| Some(*m) == right.ty.typmod);
        let bind = |source: &BoundColumn| {
            let direct = source.ty.typmod == typmod && source.form() == ColumnForm::Direct;
            let form = if direct { ColumnForm::Direct } else { ColumnForm::Relabeled };
            (source.target.clone(), form)
        };
        let (target, merged) = match form {
            // PostgreSQL: prefers an unmodified input for INNER JOIN USING. Equal numerics
            // can have different display scales, which changes the rounding of AVG.
            JoinForm::Inner if left.ty.typmod.is_some() && right.ty.typmod.is_none() => bind(right),
            JoinForm::Inner | JoinForm::Left => bind(left),
            // SQL: an unmatched right row has a key on the right side only.
            JoinForm::Right => bind(right),
            // SQL: an unmatched row of a FULL JOIN has a key on its own side only.
            JoinForm::Full => {
                let [left, right] = [left_target.clone(), right_target.clone()];
                let key = ScalarExpression::binary(BinaryOp::Coalesce, left, right);
                (key, ColumnForm::Direct)
            }
        };
        let eq = ScalarExpression::binary(BinaryOp::Eq, left_target, right_target);
        let ty = ColumnType { typmod, ..left.ty };
        Ok((
            BoundColumn {
                name,
                target,
                ty,
                merged: Some(merged),
                integer: left.integer.max(right.integer),
            },
            eq,
        ))
    }

    fn join_form_and_condition<'j>(&self, join: &'j Join) -> Result<(JoinForm, JoinCondition<'j>)> {
        let join_span = join.span();
        if join.global {
            return Err(self.unsupported("GLOBAL JOIN", join_span));
        }
        let extended = self.dialect.supports(Extension::JoinForms);
        #[expect(clippy::wildcard_enum_match_arm, reason = "sqlparser AST whitelist")]
        let (form, constraint) = match &join.join_operator {
            JoinOperator::Join(constraint) | JoinOperator::Inner(constraint) => {
                (JoinForm::Inner, constraint)
            }
            JoinOperator::Left(constraint) | JoinOperator::LeftOuter(constraint) => {
                (JoinForm::Left, constraint)
            }
            JoinOperator::Right(constraint) | JoinOperator::RightOuter(constraint) if extended => {
                (JoinForm::Right, constraint)
            }
            JoinOperator::FullOuter(constraint) if extended => (JoinForm::Full, constraint),
            JoinOperator::CrossJoin(JoinConstraint::None) if extended => {
                return Ok((JoinForm::Inner, JoinCondition::Always));
            }
            _ => {
                let supported = if extended {
                    "only INNER, LEFT, RIGHT, FULL and CROSS joins are supported"
                } else {
                    "only INNER JOIN and LEFT JOIN are supported"
                };
                let construct = format!("unsupported JOIN type ({supported})");
                return Err(self.unsupported_or(construct, join.join_operator.span(), join_span));
            }
        };
        let (cols, alias) = match constraint {
            JoinConstraint::On(expr) => return Ok((form, JoinCondition::On(expr))),
            JoinConstraint::Using(cols) => (cols, None),
            JoinConstraint::UsingAlias(cols, alias) => (cols, Some(alias)),
            JoinConstraint::Natural if extended => {
                return Ok((form, JoinCondition::Natural(join_span)));
            }
            JoinConstraint::Natural => {
                return Err(self.unsupported_or("NATURAL JOIN", constraint.span(), join_span));
            }
            JoinConstraint::None => {
                return Err(self.unsupported("JOIN without ON or USING clause", join_span));
            }
        };
        Ok((form, JoinCondition::Using(UsingClause { cols, alias, span: constraint.span() })))
    }

    fn lower_table_factor(
        &self,
        factor: &TableFactor,
    ) -> Result<(RelationalExpression, TableScope, Span)> {
        let factor_span = factor.span();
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
        let (alias_name, scope_span) = match alias {
            Some((alias_name, alias_span)) => (Some(alias_name), alias_span),
            None => (None, name_span),
        };
        let written_parts = if alias_name.is_some() { 1 } else { name.0.len() };
        let (plan, table_scope) =
            self.resolve_table_relation(&qualifier, alias_name, name_span, written_parts)?;
        Ok((plan, table_scope, scope_span))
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
            let scope_rel = alias_name.unwrap_or_else(|| qualifier.name().clone());
            let plan = RelationalExpression::Rename {
                input: Box::new(cte.query.plan.clone()),
                alias: scope_rel.clone(),
            };
            let scope_name = TableQualifier::unqualified(scope_rel);
            let mut scope =
                TableScope::from_schema(scope_name, &cte.query.output_schema, ScopeOrigin::Cte);
            for (column, label) in scope.columns.iter_mut().zip(&cte.labels) {
                column.name = label.clone();
            }
            for (column, ty) in scope.columns.iter_mut().zip(&cte.types) {
                column.integer = ty.integer;
            }
            return Ok((plan, scope));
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

    fn lower_table_alias(&self, table_alias: &TableAlias) -> Result<(RelationName, Span)> {
        let TableAlias { explicit: _, name, columns, at } = table_alias;
        self.check_alias_name(name)?;
        let alias_span = table_alias.span();
        let clauses = [
            ((!columns.is_empty()).then_some(alias_span), "table column aliases"),
            (at.is_some().then_some(alias_span), "table AT alias"),
        ];
        self.reject_clauses(alias_span, clauses)?;
        Ok((self.relation_name(name), name.span))
    }

    fn check_alias_name(&self, name: &Ident) -> Result<()> {
        if self.dialect.reserved(name) {
            return Err(self.unsupported("unquoted reserved word in table alias", name.span));
        }
        Ok(())
    }
}

pub(super) fn join_plan(
    kind: JoinKind,
    left: RelationalExpression,
    right: RelationalExpression,
    on: ScalarExpression,
) -> RelationalExpression {
    RelationalExpression::Join { kind, left: Box::new(left), right: Box::new(right), on }
}

const fn always() -> ScalarExpression {
    ScalarExpression::Literal(Literal::Bool(true))
}

pub(super) fn contains_limit(plan: &RelationalExpression) -> bool {
    plan.nodes().into_iter().any(|node| matches!(node, RelationalExpression::Limit { .. }))
}
