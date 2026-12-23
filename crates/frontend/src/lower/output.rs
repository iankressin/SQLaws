use std::collections::BTreeSet;

use sqlparser::ast::{Expr, Function, Query, SelectItem};
use sqlws_ir::{ColumnName, Literal, ProjectionItem, RelationalExpression, ScalarExpression};

use super::aggregate::SelectAggregates;
use super::analyze::Names;
use super::case::is_nullif;
use super::cast::ConstantOperand;
use super::cast_type::CastTarget;
use super::integer::ProjectionType;
use super::parameters::Parameters;
use super::parse::parse_query;
use super::rewrite::unwrap_nested;
use super::scope::FromScope;
use super::select::BoundProjection;
use super::{LoweredQuery, Lowerer, Result};
use crate::SchemaSpec;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProjectionMode {
    Values,
    Descriptor,
}

#[derive(Clone, Copy)]
pub(super) struct OutputNames {
    pub(super) mode: ProjectionMode,
    /// How many of the first outputs a column alias list names.
    pub(super) listed: usize,
}

pub(crate) fn describe_sql(
    sql: &str,
    schema: &SchemaSpec,
    parameters: &Parameters,
) -> Result<LoweredQuery> {
    let query = parse_query(sql, schema.dialect())?;
    let lowerer = Lowerer::for_rows(sql, schema, parameters);
    let result = lowerer.lower_query(&query);
    if lowerer.dialect.supports(crate::dialects::Extension::DescribeCasts) {
        result.or_else(|_| lowerer.describe_query(&query))
    } else {
        result
    }
}

impl Lowerer<'_> {
    fn describe_query(&self, query: &Query) -> Result<LoweredQuery> {
        let names = OutputNames { mode: ProjectionMode::Descriptor, listed: 0 };
        let mut lowered = self.exposed(self.lower_projection(query, names)?)?;
        lowered.plan = RelationalExpression::Filter {
            input: Box::new(lowered.plan),
            predicate: ScalarExpression::Literal(Literal::Bool(false)),
        };
        Ok(lowered)
    }

    fn function_label(&self, function: &Function) -> Result<ColumnName> {
        let name = self.single_ident(&function.name, "qualified function name")?;
        Ok(ColumnName::new(self.dialect.normalize(name)))
    }

    // PostgreSQL: labels an output after its function, and an operator, literal or parameter
    // `?column?`. A cast takes the name of its type, which sqlws does not keep as written.
    pub(super) fn implicit_label(&self, expr: &Expr) -> Result<Option<ColumnName>> {
        if !self.dialect.supports(crate::dialects::Extension::ImplicitLabels) {
            return Ok(None);
        }
        let expr = unwrap_nested(expr);
        if let Expr::Function(function) = expr {
            return self.function_label(function).map(Some);
        }
        let cast = matches!(expr, Expr::Cast { .. } | Expr::TypedString(_));
        Ok((!cast).then(|| ColumnName::new("?column?")))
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
            && !self.is_scalar_function(function)
            && !is_nullif(function)
        {
            let alias = self.function_label(function)?;
            let lowered = aggs.aggregate(self, function, Some(&alias), scope)?;
            let ty = self.projected_type(expr, &lowered, scope, Some(aggs))?;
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
