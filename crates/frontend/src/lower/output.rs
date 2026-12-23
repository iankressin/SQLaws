use std::collections::BTreeSet;

use sqlparser::ast::{Expr, SelectItem};
use sqlws_ir::{ColumnName, Literal, ProjectionItem, RelationalExpression, ScalarExpression};

use super::aggregate::SelectAggregates;
use super::analyze::Names;
use super::cast::ConstantOperand;
use super::cast_type::CastTarget;
use super::coalesce::is_coalesce;
use super::integer::ProjectionType;
use super::parameters::Parameters;
use super::parse::parse_query;
use super::rewrite::unwrap_nested;
use super::scope::FromScope;
use super::select::BoundProjection;
use super::{LoweredStatement, Lowerer, Result};
use crate::SchemaSpec;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProjectionMode {
    Values,
    Descriptor,
}

pub(crate) fn describe_sql(
    sql: &str,
    schema: &SchemaSpec,
    parameters: &Parameters,
) -> Result<LoweredStatement> {
    let query = parse_query(sql, schema.dialect())?;
    let lower = |mode| Lowerer::for_rows(sql, schema, parameters).lower_statement(&query, mode);
    let result = lower(ProjectionMode::Values);
    if result.is_ok() || !schema.dialect().supports(crate::dialects::Extension::DescribeCasts) {
        return result;
    }
    let mut described = lower(ProjectionMode::Descriptor)?;
    described.query.plan = RelationalExpression::Filter {
        input: Box::new(described.query.plan),
        predicate: ScalarExpression::Literal(Literal::Bool(false)),
    };
    Ok(described)
}

impl Lowerer<'_> {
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
            let alias = ColumnName::new(self.dialect.normalize(name));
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
            |name| ColumnName::new(self.dialect.normalize(name)),
        );
        aggs.record_column(column);
        let expr = ScalarExpression::Literal(Literal::TypedNull(target.ty.sql_type()));
        Ok(Some((ProjectionItem { expr, alias }, ProjectionType::cast(target))))
    }
}

/// Renames the items that the plan cannot name as the query does, and returns the query's names.
pub(super) fn plan_labels(
    items: &mut [ProjectionItem],
    types: &[ProjectionType],
    mode: ProjectionMode,
) -> Vec<ColumnName> {
    if mode == ProjectionMode::Descriptor {
        let labels = disambiguate_repeated_labels(items);
        if !labels.is_empty() {
            return labels;
        }
    }
    let labels: Vec<_> = items.iter().map(|item| item.alias.clone()).collect();
    let known: BTreeSet<_> = labels
        .iter()
        .zip(types)
        .filter_map(|(label, ty)| ty.source.unknown().is_none().then_some(label))
        .collect();
    for (index, (item, ty)) in items.iter_mut().zip(types).enumerate() {
        if ty.source.unknown().is_some() && !known.contains(&item.alias) {
            item.alias = ColumnName::new(format!("__sqlws_unread_{index}"));
        }
    }
    labels
}

fn disambiguate_repeated_labels(items: &mut [ProjectionItem]) -> Vec<ColumnName> {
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
