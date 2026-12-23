//! The rows for which `PostgreSQL` can evaluate a division in WHERE.

use sqlparser::tokenizer::Span;
use sqlws_ir::{
    ColumnRef, IrError, JoinKind, Literal, RelationName, RelationalExpression, ScalarExpression,
    ZeroDivisorSite, validate_plan,
};

use super::super::from::join_plan;
use super::super::{Lowerer, Result};
use super::Division;

const GROUPS: &str = "GROUP BY or an aggregate";
const DISTINCT: &str = "SELECT DISTINCT";
const LIMIT: &str = "LIMIT";
const OPTIONAL: &str = "the optional side of a LEFT JOIN";

/// Where a column of a plan gets its value.
enum Origin<'p> {
    Table(&'p RelationalExpression, ColumnRef),
    Expression(&'p ScalarExpression, &'p RelationalExpression),
    /// The same value in the input of a step that chooses or adds rows.
    Step(&'static str, ColumnRef, &'p RelationalExpression),
    /// A step that `PostgreSQL` finishes before it tests the filter.
    Result(&'static str),
}

/// Each table a division reads. Its unfiltered copy has a name of its own.
#[derive(Default)]
struct BaseTables<'p>(Vec<&'p RelationalExpression>);

fn base_name(index: usize) -> RelationName {
    RelationName::new(format!("__sqlws_base_{index}"))
}

impl<'p> BaseTables<'p> {
    fn column(&mut self, scan: &'p RelationalExpression, column: ColumnRef) -> ScalarExpression {
        let known = self.0.iter().position(|table| std::ptr::eq(*table, scan));
        let index = known.unwrap_or(self.0.len());
        if known.is_none() {
            self.0.push(scan);
        }
        ScalarExpression::Column(ColumnRef::qualified(base_name(index), column.column))
    }

    // SQL: a join of all rows contains the rows of every join order.
    fn rows(self) -> Option<RelationalExpression> {
        let scans = self.0.into_iter().enumerate().filter_map(|(index, scan)| {
            let RelationalExpression::Scan { table, .. } = scan else { return None };
            Some(RelationalExpression::Scan { table: table.clone(), alias: Some(base_name(index)) })
        });
        let every = ScalarExpression::Literal(Literal::Bool(true));
        scans.reduce(|left, right| join_plan(JoinKind::Inner, left, right, every.clone()))
    }
}

impl Lowerer<'_> {
    // PostgreSQL: tests the conditions of a WHERE clause in any order, and moves them into a CTE.
    pub(in crate::lower) fn evaluate_filter(
        &self,
        predicate: &ScalarExpression,
        input: &RelationalExpression,
        span: Span,
    ) -> Result<()> {
        self.evaluated.borrow_mut().open.clear();
        if self.divisions.borrow().is_empty() {
            return Ok(());
        }
        let mut sites = Vec::new();
        self.filter_sites(predicate, input, (None, span), &mut sites)?;
        self.evaluated.borrow_mut().sites.extend(sites);
        Ok(())
    }

    fn filter_sites(
        &self,
        expr: &ScalarExpression,
        input: &RelationalExpression,
        (step, span): (Option<&'static str>, Span),
        sites: &mut Vec<ZeroDivisorSite>,
    ) -> Result<()> {
        for node in expr.nodes() {
            let division = self.divisions.borrow().values().find(|d| d.computes(node)).cloned();
            let Some(division) = division else { continue };
            if let Some(step) = step {
                return Err(self.untraced(&division, step, span));
            }
            sites.push(self.unfiltered_site(&division, input, span)?);
        }
        for column in expr.columns() {
            match self.origin(column, input).map_err(|source| self.ir_error(source, span))? {
                Origin::Table(..) | Origin::Result(_) => {}
                Origin::Expression(expr, input) => {
                    self.filter_sites(expr, input, (step, span), sites)?;
                }
                Origin::Step(name, column, input) => {
                    let column = ScalarExpression::Column(column);
                    self.filter_sites(&column, input, (step.or(Some(name)), span), sites)?;
                }
            }
        }
        Ok(())
    }

    fn unfiltered_site(
        &self,
        division: &Division,
        input: &RelationalExpression,
        span: Span,
    ) -> Result<ZeroDivisorSite> {
        let mut tables = BaseTables::default();
        let operands = division.operands.try_map(|operand| {
            self.base_value(operand, input, &mut tables)
                .map_err(|source| self.ir_error(source, span))?
                .map_err(|step| self.untraced(division, step, span))
        })?;
        let rows = tables.rows().unwrap_or_else(|| input.clone());
        Ok(division.site(operands, rows))
    }

    fn untraced(
        &self,
        division: &Division,
        step: &'static str,
        span: Span,
    ) -> crate::error::FrontendError {
        let expression = &division.expression;
        self.unsupported(format!("filter on `{expression}`, which reads a result of {step}"), span)
    }

    /// The value in terms of the tables, or the step that hides them.
    fn base_value<'p>(
        &self,
        expr: &ScalarExpression,
        input: &'p RelationalExpression,
        tables: &mut BaseTables<'p>,
    ) -> Result<Result<ScalarExpression, &'static str>, IrError> {
        let mut hidden = None;
        let value = expr.try_map_columns(&mut |column| {
            let step = match self.origin(column, input)? {
                Origin::Table(scan, column) => return Ok(tables.column(scan, column)),
                Origin::Expression(expr, input) => match self.base_value(expr, input, tables)? {
                    Ok(value) => return Ok(value),
                    Err(step) => step,
                },
                Origin::Step(step, ..) | Origin::Result(step) => step,
            };
            hidden = Some(step);
            Ok::<_, IrError>(ScalarExpression::Column(column.clone()))
        })?;
        Ok(hidden.map_or(Ok(value), Err))
    }

    fn origin<'p>(
        &self,
        column: &ColumnRef,
        plan: &'p RelationalExpression,
    ) -> Result<Origin<'p>, IrError> {
        use RelationalExpression::{Aggregate, Distinct, Filter, Join, Limit, Project, Rename};

        let unknown = || IrError::UnknownColumn(column.clone());
        if let Filter { input, .. } = plan {
            return self.origin(column, input);
        }
        if let Project { input, items } = plan {
            let item = items.iter().find(|item| item.alias == column.column).ok_or_else(unknown)?;
            return Ok(Origin::Expression(&item.expr, input));
        }
        if let Rename { input, .. } = plan {
            let position = validate_plan(self.catalog, plan)?.position(column)?;
            let schema = validate_plan(self.catalog, input)?;
            let source = schema.columns.get(position).ok_or_else(unknown)?;
            let source = ColumnRef { table: source.qualifier.clone(), column: source.name.clone() };
            return self.origin(&source, input);
        }
        if let Join { kind, left, right, .. } = plan {
            if validate_plan(self.catalog, left)?.resolve(column).is_ok() {
                return self.origin(column, left);
            }
            if *kind == JoinKind::Left {
                return Ok(Origin::Step(OPTIONAL, column.clone(), right));
            }
            return self.origin(column, right);
        }
        if let Aggregate { input, group_by, .. } = plan {
            let position = validate_plan(self.catalog, plan)?.position(column)?;
            let key = group_by.get(position);
            return Ok(
                key.map_or(Origin::Result(GROUPS), |key| Origin::Step(GROUPS, key.clone(), input))
            );
        }
        if let Distinct { input } = plan {
            return Ok(Origin::Step(DISTINCT, column.clone(), input));
        }
        if let Limit { .. } = plan {
            return Ok(Origin::Result(LIMIT));
        }
        Ok(Origin::Table(plan, column.clone()))
    }
}
