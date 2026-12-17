use std::collections::BTreeSet;

use sqlparser::ast::{Expr, Query, SelectItem};
use sqlws_ir::{
    Catalog, ColumnName, Literal, ProjectionItem, RelationalExpression, ScalarExpression,
};

use super::aggregate::SelectAggregates;
use super::analyze::Names;
use super::cast::ConstantOperand;
use super::cast_type::CastTarget;
use super::coalesce::is_coalesce;
use super::integer::ProjectionType;
use super::parameters::Parameters;
use super::parse::{normalize_ident, parse_query};
use super::rewrite::unwrap_nested;
use super::scope::FromScope;
use super::select::BoundProjection;
use super::{LoweredQuery, Lowerer, Result};
use crate::temporal::SessionSettings;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProjectionMode {
    Values,
    Descriptor,
}

pub(crate) fn describe_sql(
    sql: &str,
    catalog: &Catalog,
    session: &SessionSettings,
    parameters: &Parameters,
) -> Result<LoweredQuery> {
    let query = parse_query(sql)?;
    let lowerer = Lowerer::new(sql, catalog, session, parameters);
    lowerer.lower_query(&query).or_else(|_| lowerer.describe_query(&query))
}

impl Lowerer<'_> {
    fn describe_query(&self, query: &Query) -> Result<LoweredQuery> {
        let mut lowered = self.lower_projection(query, ProjectionMode::Descriptor)?.exposed();
        lowered.plan = RelationalExpression::Filter {
            input: Box::new(lowered.plan),
            predicate: ScalarExpression::Literal(Literal::Bool(false)),
        };
        Ok(lowered)
    }

    pub(super) fn describe_item(
        &self,
        item: &SelectItem,
        scope: &FromScope,
        aggs: &mut SelectAggregates,
    ) -> Result<Option<BoundProjection>> {
        let (expr, alias) = match item {
            SelectItem::UnnamedExpr(expr) => (expr, None),
            SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias)),
            SelectItem::Wildcard(_)
            | SelectItem::QualifiedWildcard(..)
            | SelectItem::ExprWithAliases { .. } => return Ok(None),
        };
        if alias.is_none()
            && let Expr::Function(function) = unwrap_nested(expr)
            && !is_coalesce(function)
        {
            let name = self.single_ident(&function.name, "qualified function name")?;
            let alias = ColumnName::new(normalize_ident(name));
            let lowered = aggs.aggregate(self, function, Some(&alias), scope)?;
            let ty = self.projected_type(expr, &lowered, scope, aggs)?;
            return Ok(Some((ProjectionItem { expr: lowered, alias }, ty)));
        }
        let Some(cast) = self.typed_constant(unwrap_nested(expr))? else { return Ok(None) };
        let ConstantOperand::Expr(operand) = cast.operand else { return Ok(None) };
        let Some(column) = self.bind_column(unwrap_nested(operand), Names::Local(scope))? else {
            return Ok(None);
        };
        let Some(target) = CastTarget::from_data_type(cast.data_type)
            .map_err(|source| self.numeric_error(source, cast.span))?
        else {
            return Ok(None);
        };
        let source = self.bound_column(&column, scope)?.ty.sql;
        self.require_explicit_cast(source, target.ty, cast.span)?;
        let alias = alias.map_or_else(
            || column.reference.column.clone(),
            |name| ColumnName::new(normalize_ident(name)),
        );
        aggs.record_column(column);
        let expr = ScalarExpression::Literal(Literal::TypedNull(target.ty.sql_type()));
        Ok(Some((ProjectionItem { expr, alias }, ProjectionType::cast(target))))
    }
}

pub(super) fn disambiguate_repeated_labels(items: &mut [ProjectionItem]) -> Vec<ColumnName> {
    let mut seen = BTreeSet::new();
    if items.iter().all(|item| seen.insert(&item.alias)) {
        return Vec::new();
    }
    items
        .iter_mut()
        .enumerate()
        .map(|(index, item)| {
            std::mem::replace(&mut item.alias, ColumnName::new(format!("__sqlws_output_{index}")))
        })
        .collect()
}
