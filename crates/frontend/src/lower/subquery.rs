use std::collections::BTreeMap;

use sqlparser::ast::{BinaryOperator, Expr, InTarget, Query, Select, SelectItem, SetExpr, Spanned};
use sqlws_ir::{
    BinaryOp, ColumnName, ColumnRef, JoinKind, Literal, OutputSchema, ProjectionItem, RelationName,
    RelationalExpression, ScalarExpression, SqlType, TableQualifier, UnaryOp,
};

use super::analyze::{Names, sql_type};
use super::compare::Operand;
use super::expr::ExprCx;
use super::from::{contains_limit, join_plan};
use super::operators::{ComparisonOp, OperatorKind, binary_operator};
use super::rewrite::{fold, negated_if, unwrap_nested, without_negation};
use super::scope::FromScope;
use super::select::{
    Clause, LoweredQuery, QUERY_CLAUSES, SELECT_CLAUSES, SelectedRows, has_wildcard_modifier,
};
use super::{Lowerer, Result};

pub(super) const WHERE_CLAUSES: &[Clause<Select>] = &[
    ("PREWHERE", |select, _| select.prewhere.as_ref().map(Spanned::span)),
    ("CONNECT BY", |select, _| select.connect_by.first().map(Spanned::span)),
];

struct ScalarComparison<'a> {
    operand: &'a Expr,
    op: ComparisonOp,
    query: &'a Query,
    negated: bool,
}

struct Subquery<'a> {
    operand: Option<&'a Expr>,
    query: &'a Query,
    kind: JoinKind,
}

impl<'a> Subquery<'a> {
    fn predicate(expr: &'a Expr) -> Option<Self> {
        let (expr, invert) = without_negation(expr);
        let kind = |negated: bool| if negated == invert { JoinKind::Semi } else { JoinKind::Anti };
        if let Expr::Exists { subquery, negated } = expr {
            return Some(Self { operand: None, query: subquery, kind: kind(*negated) });
        }
        let Expr::In { expr: left, target: InTarget::Subquery(query), negated, global: false } =
            expr
        else {
            return None;
        };
        Some(Self { operand: Some(left.as_ref()), query, kind: kind(*negated) })
    }
}

impl Lowerer<'_> {
    pub(super) fn lower_where(
        &self,
        input: RelationalExpression,
        terms: &[&Expr],
        schema: &OutputSchema,
        from: &FromScope,
    ) -> Result<RelationalExpression> {
        let mut input = input;
        let mut conditions = Vec::with_capacity(terms.len());
        for term in terms {
            let (rows, condition) = self.lower_terms(input, term, schema, from)?;
            input = rows;
            conditions.extend(condition);
        }
        Ok(match fold(BinaryOp::And, conditions) {
            None => input,
            Some(predicate) => RelationalExpression::Filter { input: Box::new(input), predicate },
        })
    }

    fn lower_terms(
        &self,
        input: RelationalExpression,
        predicate: &Expr,
        schema: &OutputSchema,
        from: &FromScope,
    ) -> Result<(RelationalExpression, Option<ScalarExpression>)> {
        if let Expr::BinaryOp { left, op: BinaryOperator::And, right } = unwrap_nested(predicate) {
            let (input, lhs) = self.lower_terms(input, left, schema, from)?;
            let (input, rhs) = self.lower_terms(input, right, schema, from)?;
            return Ok((input, fold(BinaryOp::And, lhs.into_iter().chain(rhs))));
        }
        if let Some(test) = Subquery::predicate(predicate) {
            self.require(
                crate::dialects::Extension::Subqueries,
                "predicate subquery",
                predicate.span(),
            )?;
            return Ok((self.lower_subquery(input, from, &test)?, None));
        }
        if let Some(test) = self.scalar_comparison(predicate)? {
            self.require(
                crate::dialects::Extension::Subqueries,
                "scalar subquery",
                predicate.span(),
            )?;
            return Ok((self.lower_scalar_comparison(input, from, &test)?, None));
        }
        self.expect_type(predicate, SqlType::Bool)?;
        Ok((input, Some(self.lower_local_expr(predicate, schema, from, None)?)))
    }

    fn scalar_comparison<'a>(&self, expr: &'a Expr) -> Result<Option<ScalarComparison<'a>>> {
        let (expr, negated) = without_negation(expr);
        let Expr::BinaryOp { left, op, right } = expr else { return Ok(None) };
        let left = unwrap_nested(left);
        let right = unwrap_nested(right);
        let comparison = || match binary_operator(op) {
            Some(OperatorKind::Comparison(comparison)) => Ok(comparison),
            Some(OperatorKind::Arithmetic(_) | OperatorKind::Logical(_)) => {
                Err(self.unsupported("scalar subquery outside comparison", expr.span()))
            }
            Some(OperatorKind::Containment { .. }) | None => {
                Err(self.unsupported_operator(op, expr.span()))
            }
        };
        let (operand, query, op) = if let Expr::Subquery(query) = right {
            (left, query, comparison()?)
        } else if let Expr::Subquery(query) = left {
            (right, query, comparison()?.flipped())
        } else {
            return Ok(None);
        };
        Ok(Some(ScalarComparison { operand, op, query, negated }))
    }

    fn lower_scalar_comparison(
        &self,
        left: RelationalExpression,
        outer: &FromScope,
        test: &ScalarComparison<'_>,
    ) -> Result<RelationalExpression> {
        let span = test.operand.span();
        let column =
            self.require_column(test.operand, outer, "non-column scalar comparison operand")?;
        let source = self.bound_column(&column, outer)?;
        let scalar = self.scalar_query(test.query)?;
        let [value] = scalar.output_schema.columns.as_slice() else {
            return Err(self.unsupported("multi-column scalar subquery", test.query.span()));
        };
        if scalar.plan.max_rows().is_none_or(|rows| rows > 1) {
            return Err(self
                .unsupported("scalar subquery could return more than one row", test.query.span()));
        }
        let types = [Some(source.ty.sql), Some(value.ty.sql)];
        self.reject_opaque(types, "opaque scalar comparison operand", span)?;
        let alias = inner_alias(outer);
        let target = ColumnRef::qualified(alias.clone(), value.name.clone());
        let right = RelationalExpression::Rename { input: Box::new(scalar.plan), alias };
        let operands = [source.target.clone(), target]
            .map(|col| Operand::typed(ScalarExpression::Column(col)));
        let comparison =
            self.lower_comparison(test.op, operands, span, &self.join_scope(&left, &right))?;
        // SQL: An empty scalar result is NULL. Even a negated comparison is then
        // UNKNOWN, so WHERE must discard the row in both cases.
        Ok(join_plan(JoinKind::Semi, left, right, negated_if(test.negated, comparison)))
    }

    fn scalar_query(&self, query: &Query) -> Result<LoweredQuery> {
        let mut inner = query.clone();
        if let SetExpr::Select(select) = inner.body.as_mut()
            && let [item] = select.projection.as_mut_slice()
            && let SelectItem::UnnamedExpr(expr) = item
            && let Expr::Function(func) = unwrap_nested(expr)
        {
            let alias = self.single_ident(&func.name, "qualified function name")?.clone();
            *item = SelectItem::ExprWithAlias { expr: expr.clone(), alias };
        }
        self.lower_query(&inner)
    }

    fn lower_subquery(
        &self,
        left: RelationalExpression,
        outer: &FromScope,
        test: &Subquery<'_>,
    ) -> Result<RelationalExpression> {
        let select = self.predicate_select(test)?;
        let (input, inner) = self.lower_from(&select.from, select.span())?;
        if inner.ranking().is_some() {
            return Err(self.unsupported("row_number() column in EXISTS or IN", select.span()));
        }
        if contains_limit(&input) {
            return Err(self.unsupported("subquery depending on LIMIT", select.span()));
        }
        let columns = self.plan_schema(&input, select.span())?;
        let (right, targets) = isolate(input, columns, outer);
        let schema = self.join_scope(&left, &right);
        let names = Names::Correlated { inner: &inner, outer, targets: &targets };
        let mut cx = ExprCx { scope: &schema, names, aggs: None };
        let matched = if let Some(operand) = test.operand {
            let eq = self.in_comparison(operand, outer, select, &mut cx)?;
            Some(if test.kind == JoinKind::Anti { true_or_unknown(eq) } else { eq })
        } else {
            self.check_exists_projection(select, &mut cx)?;
            None
        };
        let lower_condition = |expr| {
            self.expect_type(expr, SqlType::Bool)?;
            self.lower_expr(expr, &mut cx)
        };
        let condition = select.selection.as_ref().map(lower_condition).transpose()?;
        let on = fold(BinaryOp::And, condition.into_iter().chain(matched))
            .unwrap_or(ScalarExpression::Literal(Literal::Bool(true)));
        Ok(join_plan(test.kind, left, right, on))
    }

    fn predicate_select<'s>(&self, test: &Subquery<'s>) -> Result<&'s Select> {
        let query = test.query;
        self.reject_any(query, QUERY_CLAUSES)?;
        if query.with.is_some() || query.order_by.is_some() || query.limit_clause.is_some() {
            let construct = "WITH, ordering or limit in a predicate subquery";
            return Err(self.unsupported(construct, query.span()));
        }
        let SetExpr::Select(select) = query.body.as_ref() else {
            return Err(self.unsupported("non-SELECT predicate subquery", query.span()));
        };
        self.reject_any(select.as_ref(), SELECT_CLAUSES)?;
        let span = select.span();
        if !self.group_by_exprs(select, span)?.is_empty() {
            return Err(self.unsupported("grouped predicate subquery", span));
        }
        match self.selected_rows(select, span)? {
            SelectedRows::PerGroup { .. } => {
                Err(self.unsupported("DISTINCT ON in a predicate subquery", span))
            }
            SelectedRows::Distinct if test.operand.is_none() => {
                Err(self.unsupported("DISTINCT in EXISTS", span))
            }
            SelectedRows::Distinct | SelectedRows::All => Ok(select),
        }
    }

    fn check_exists_projection(&self, select: &Select, cx: &mut ExprCx<'_>) -> Result<()> {
        for item in &select.projection {
            if let SelectItem::Wildcard(options) = item
                && !has_wildcard_modifier(options)
            {
                continue;
            }
            let expr = self.select_item_expr(item, "EXISTS target")?;
            if !matches!(expr, Expr::Value(_)) && self.column_ref(expr)?.is_none() {
                return Err(self
                    .unsupported("EXISTS target other than a column, literal or *", expr.span()));
            }
            self.lower_expr(expr, cx)?;
        }
        Ok(())
    }

    fn in_comparison(
        &self,
        operand: &Expr,
        outer: &FromScope,
        select: &Select,
        cx: &mut ExprCx<'_>,
    ) -> Result<ScalarExpression> {
        let lhs =
            self.require_column(unwrap_nested(operand), outer, "non-column IN subquery operand")?;
        let left = self.bound_column(&lhs, outer)?;
        let [item] = select.projection.as_slice() else {
            return Err(self.unsupported("multi-column IN subquery", select.span()));
        };
        let expr = self.select_item_expr(item, "IN subquery target")?;
        if self.column_ref(expr)?.is_none() {
            return Err(self.unsupported("non-column IN subquery target", expr.span()));
        }
        let operands = [
            Operand::typed(ScalarExpression::Column(left.target.clone())),
            Operand::typed(self.lower_expr(expr, cx)?),
        ];
        let types = operands.iter().map(|operand| self.operand_type(operand, cx.scope, sql_type));
        self.reject_opaque(types, "opaque IN subquery operand", expr.span())?;
        self.lower_comparison(ComparisonOp::Eq, operands, expr.span(), cx.scope)
    }

    fn select_item_expr<'i>(&self, item: &'i SelectItem, construct: &str) -> Result<&'i Expr> {
        let (SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. }) = item else {
            return Err(self.unsupported(construct, item.span()));
        };
        Ok(unwrap_nested(expr))
    }
}

fn inner_alias(outer: &FromScope) -> RelationName {
    let mut name = String::from("__sqlws_inner");
    while outer.has_scope(&TableQualifier::unqualified(RelationName::new(name.clone()))) {
        name.push('_');
    }
    RelationName::new(name)
}

fn isolate(
    input: RelationalExpression,
    schema: OutputSchema,
    outer: &FromScope,
) -> (RelationalExpression, BTreeMap<ColumnRef, ColumnRef>) {
    let alias = inner_alias(outer);
    let mut targets = BTreeMap::new();
    let mut items = Vec::new();
    for (index, column) in schema.columns.into_iter().enumerate() {
        let source = ColumnRef { table: column.qualifier, column: column.name };
        let name = ColumnName::new(format!("c{index}"));
        targets.insert(source.clone(), ColumnRef::qualified(alias.clone(), name.clone()));
        items.push(ProjectionItem { expr: ScalarExpression::Column(source), alias: name });
    }
    let projection = RelationalExpression::Project { input: Box::new(input), items };
    (RelationalExpression::Rename { input: Box::new(projection), alias }, targets)
}

// SQL: A qualifying row defeats NOT IN even when its equality comparison is UNKNOWN.
fn true_or_unknown(eq: ScalarExpression) -> ScalarExpression {
    let unknown = ScalarExpression::unary(UnaryOp::IsNull, eq.clone());
    ScalarExpression::binary(BinaryOp::Or, eq, unknown)
}
