mod ratio;

use sqlparser::ast::{
    BinaryOperator, CastKind, DataType, Expr, Ident, ObjectNamePart, Query, SelectItem, SetExpr,
    Spanned, TableFactor, TableWithJoins, Value, ValueWithSpan,
};
use sqlws_ir::{ColumnName, ZeroDivisorSite};

use super::cast::ConstantOperand;
use super::cast_type::{CastTarget, CastType};
use super::parameters::Parameters;
use super::parse::parse_query_with_divisions;
use super::rewrite::unwrap_nested;
use super::{LoweredQuery, Lowerer, Result};
use crate::schema::SchemaSpec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProjectionUse {
    Original,
    Operands,
}

pub(crate) fn lower_zero_divisors(
    sql: &str,
    schema: &SchemaSpec,
    projection: ProjectionUse,
    parameters: &Parameters,
) -> Result<(LoweredQuery, Vec<ZeroDivisorSite>)> {
    let (mut query, total) = parse_query_with_divisions(sql, schema.dialect())?;
    let lowerer = Lowerer::from_schema(sql, schema, parameters);
    if total == 0 {
        return Ok((lowerer.lower_query(&query)?, Vec::new()));
    }
    lowerer.require(crate::dialects::Extension::DivisionChecks, "division checks", query.span())?;
    if projection == ProjectionUse::Original {
        return Err(lowerer.unsupported("division with other laws", query.span()));
    }
    let divisions = lowerer.project_operands(&mut query)?;
    if divisions.len() != total {
        let reason = "division outside a top-level SELECT item";
        return Err(lowerer.unsupported(reason, query.span()));
    }
    Ok((lowerer.lower_query(&query)?, divisions))
}

impl Lowerer<'_> {
    fn project_operands(&self, query: &mut Query) -> Result<Vec<ZeroDivisorSite>> {
        let span = query.span();
        let SetExpr::Select(select) = query.body.as_mut() else {
            return Err(self.unsupported("division outside a simple SELECT", span));
        };
        if query.with.is_some()
            || query.order_by.is_some()
            || query.limit_clause.is_some()
            || select.distinct.is_some()
        {
            let unsupported = "division with WITH, ORDER BY, LIMIT or DISTINCT";
            return Err(self.unsupported(unsupported, span));
        }
        if select.from.iter().any(reads_subquery) {
            return Err(self.unsupported("division over a subquery in FROM", span));
        }
        let mut divisions = Vec::new();
        let output = &mut select.projection;
        for item in std::mem::take(output) {
            let expr = match &item {
                SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                    Some(unwrap_nested(expr))
                }
                SelectItem::ExprWithAliases { .. }
                | SelectItem::Wildcard(_)
                | SelectItem::QualifiedWildcard(..) => None,
            };
            let Some(Expr::BinaryOp { op: BinaryOperator::Divide, left, right }) = expr else {
                output.push(item);
                continue;
            };
            divisions.push(self.project_division(
                [left, right],
                &select.from,
                output,
                divisions.len(),
            )?);
        }
        Ok(divisions)
    }

    fn project_division(
        &self,
        [left, right]: [&Expr; 2],
        from: &[TableWithJoins],
        output: &mut Vec<SelectItem>,
        index: usize,
    ) -> Result<ZeroDivisorSite> {
        let expression = format!("{left} / {right}");
        let (denominator, guard) = self.divisor(self.widened_operand(right)?)?;
        if bare_null(denominator) && guard.map_or_else(|| bare_null(left), bare_null) {
            return Err(self.unsupported("division with ambiguous NULL types", right.span()));
        }
        let ratio = self.ratio_count(left, denominator, from)?;
        let mut project = |expr: &Expr, role: &str| -> Result<ColumnName> {
            let name = format!("__sqlws_division_{index}_{role}");
            let expr = operand(self.widened_operand(expr)?);
            output.push(SelectItem::ExprWithAlias { expr, alias: Ident::new(name.clone()) });
            Ok(ColumnName::new(name))
        };
        Ok(ZeroDivisorSite {
            expression,
            numerator: project(ratio.as_ref().unwrap_or(left), "numerator")?,
            denominator: project(denominator, "denominator")?,
            null_if: guard.map(|value| project(value, "null_if")).transpose()?,
        })
    }

    fn divisor<'e>(&self, expr: &'e Expr) -> Result<(&'e Expr, Option<&'e Expr>)> {
        let Expr::Function(func) = expr else { return Ok((expr, None)) };
        if !matches!(func.name.0.as_slice(), [ObjectNamePart::Identifier(name)]
            if name.quote_style.is_none() && name.value.eq_ignore_ascii_case("nullif"))
        {
            return Ok((expr, None));
        }
        self.reject_call_modifiers(func, Some("NULLIF FILTER clause"))?;
        let [value, guard] = self.binary_arguments(func, "NULLIF")?;
        Ok((value, Some(guard)))
    }

    fn widened_operand<'e>(&self, expr: &'e Expr) -> Result<&'e Expr> {
        let expr = unwrap_nested(expr);
        let Some(cast) = self.typed_constant(expr)? else { return Ok(expr) };
        let ConstantOperand::Expr(inner) = cast.operand else { return Ok(expr) };
        let target = CastTarget::from_data_type(cast.data_type)
            .map_err(|source| self.numeric_error(source, cast.span))?;
        let Some(CastTarget { ty: CastType::Numeric, typmod: None, .. }) = target else {
            return Ok(expr);
        };
        // PostgreSQL: widening a number to unconstrained numeric preserves zero, NULL and NaN.
        let inner = unwrap_nested(inner);
        if matches!(inner, Expr::Value(value) if !matches!(value.value, Value::Number(..))) {
            return Ok(expr);
        }
        Ok(inner)
    }
}

fn reads_subquery(tables: &TableWithJoins) -> bool {
    let joined = tables.joins.iter().map(|join| &join.relation);
    std::iter::once(&tables.relation).chain(joined).any(|factor| {
        matches!(factor, TableFactor::Derived { .. })
            || matches!(factor, TableFactor::NestedJoin { table_with_joins, .. }
                if reads_subquery(table_with_joins))
    })
}

fn bare_null(expr: &Expr) -> bool {
    matches!(unwrap_nested(expr), Expr::Value(ValueWithSpan { value: Value::Null, .. }))
}

fn operand(expr: &Expr) -> Expr {
    if !bare_null(expr) {
        return expr.clone();
    }
    Expr::Cast {
        kind: CastKind::DoubleColon,
        expr: Box::new(expr.clone()),
        data_type: DataType::Int(None),
        format: None,
    }
}
