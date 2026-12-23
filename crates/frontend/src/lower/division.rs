mod ratio;

use sqlparser::ast::{
    BinaryOperator, CastKind, DataType, ExactNumberInfo, Expr, Ident, Query, SelectItem, SetExpr,
    Spanned, TableFactor, TableWithJoins, Value, ValueWithSpan,
};
use sqlws_ir::{BinaryOp, ColumnName, RelationalExpression, ScalarExpression, ZeroDivisorSite};

use super::case::is_nullif;
use super::cast::ConstantOperand;
use super::cast_type::{CastTarget, CastType};
use super::parameters::Parameters;
use super::parse::{parse_query_with_divisions, single_quoted};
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
        let reason = "division outside a top-level SELECT item or a CASE result in one";
        return Err(lowerer.unsupported(reason, query.span()));
    }
    let operands = lowerer.lower_query(&query)?;
    // PostgreSQL: a generic plan keeps every parameter, so the fixed value of one cannot show that
    // planning removes a constant division.
    if parameters.any_fixed()
        && divisions.iter().any(|site| site.reached.is_some() && is_constant(site, &operands.plan))
    {
        let reason = "constant division in CASE with a fixed parameter";
        return Err(lowerer.unsupported(reason, query.span()));
    }
    Ok((operands, divisions))
}

fn is_constant(site: &ZeroDivisorSite, plan: &RelationalExpression) -> bool {
    let RelationalExpression::Project { items, .. } = plan else { return true };
    let operands = [Some(&site.numerator), Some(&site.denominator), site.null_if.as_ref()];
    items
        .iter()
        .filter(|item| operands.contains(&Some(&item.alias)))
        .all(|item| !reads_every_row(&item.expr))
}

// PostgreSQL: can fold an expression that names a column to a constant if it also has a NULL
// constant, a COALESCE or a CASE.
fn reads_every_row(expr: &ScalarExpression) -> bool {
    let foldable = |node: &ScalarExpression| {
        matches!(
            node,
            ScalarExpression::Case { .. } | ScalarExpression::Binary { op: BinaryOp::Coalesce, .. }
        ) || matches!(node, ScalarExpression::Literal(value) if value.is_null())
    };
    !expr.columns().is_empty() && !expr.nodes().into_iter().any(foldable)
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
        for mut item in std::mem::take(output) {
            let (SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. }) =
                &mut item
            else {
                output.push(item);
                continue;
            };
            let found = self.project_divisions(expr, &select.from, output, divisions.len())?;
            if found.is_empty() {
                output.push(item);
            }
            divisions.extend(found);
        }
        Ok(divisions)
    }

    fn project_divisions(
        &self,
        expr: &mut Expr,
        from: &[TableWithJoins],
        output: &mut Vec<SelectItem>,
        first: usize,
    ) -> Result<Vec<ZeroDivisorSite>> {
        let removed = take_divisions(expr);
        let in_case = !removed.is_empty() && matches!(unwrap_nested(expr), Expr::Case { .. });
        if in_case {
            for result in results(expr) {
                self.require_known_type(result)?;
            }
            output.push(named(expr.clone(), &format!("__sqlws_case_{first}")));
        }
        let mut divisions = Vec::with_capacity(removed.len());
        for (index, (position, [left, right])) in (first..).zip(removed) {
            let mut site = self.project_division([&left, &right], from, output, index)?;
            if in_case {
                let name = format!("__sqlws_division_{index}_reached");
                output.push(named(reached(expr, position), &name));
                site.reached = Some(ColumnName::new(name));
            }
            divisions.push(site);
        }
        Ok(divisions)
    }

    // PostgreSQL: gives a string or parameter in a CASE the type of the other results, and the type
    // of a division follows from operands that are not lowered yet.
    fn require_known_type(&self, result: &Expr) -> Result<()> {
        let untyped = match self.parameter_use(result)? {
            Some(parameter) => self.known_parameter_type(parameter).is_none(),
            None => single_quoted(unwrap_nested(result)).is_some(),
        };
        if untyped {
            let reason = "CASE with a division and a string or parameter without a type";
            return Err(self.unsupported(reason, result.span()));
        }
        Ok(())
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
            output.push(named(operand(self.widened_operand(expr)?), &name));
            Ok(ColumnName::new(name))
        };
        Ok(ZeroDivisorSite {
            expression,
            numerator: project(ratio.as_ref().unwrap_or(left), "numerator")?,
            denominator: project(denominator, "denominator")?,
            null_if: guard.map(|value| project(value, "null_if")).transpose()?,
            reached: None,
        })
    }

    fn divisor<'e>(&self, expr: &'e Expr) -> Result<(&'e Expr, Option<&'e Expr>)> {
        let Expr::Function(func) = expr else { return Ok((expr, None)) };
        if !is_nullif(func) {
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
    if bare_null(expr) { null(DataType::Int(None)) } else { expr.clone() }
}

fn null(data_type: DataType) -> Expr {
    Expr::Cast {
        kind: CastKind::DoubleColon,
        expr: Box::new(Expr::value(Value::Null)),
        data_type,
        format: None,
    }
}

fn named(expr: Expr, alias: &str) -> SelectItem {
    SelectItem::ExprWithAlias { expr, alias: Ident::new(alias) }
}

/// The values a CASE can return, including those of a CASE it returns. Any other expression
/// returns itself.
fn results(expr: &mut Expr) -> Vec<&mut Expr> {
    if let Expr::Case { conditions, else_result, .. } = expr {
        let values = conditions.iter_mut().map(|when| &mut when.result);
        return values.chain(else_result.as_deref_mut()).flat_map(results).collect();
    }
    if let Expr::Nested(inner) = expr {
        return results(inner);
    }
    vec![expr]
}

/// Replaces each result of `expr` that is a division with NULL. Returns the operands and the
/// position of each one among the results.
fn take_divisions(expr: &mut Expr) -> Vec<(usize, [Expr; 2])> {
    let mut divisions = Vec::new();
    for (position, result) in results(expr).into_iter().enumerate() {
        if let Expr::BinaryOp { op: BinaryOperator::Divide, left, right } = result {
            divisions.push((position, [(**left).clone(), (**right).clone()]));
            *result = null(DataType::Numeric(ExactNumberInfo::None));
        }
    }
    divisions
}

/// `expr` with TRUE as the result at `position` and FALSE as every other result.
fn reached(expr: &Expr, position: usize) -> Expr {
    let mut reached = expr.clone();
    for (index, result) in results(&mut reached).into_iter().enumerate() {
        *result = Expr::value(Value::Boolean(index == position));
    }
    reached
}
