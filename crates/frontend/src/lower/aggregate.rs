use std::collections::{BTreeMap, BTreeSet};

use sqlparser::ast::{
    DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, Select, Spanned,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    AggArg, AggFunc, AggOp, AggregateExpression, ColumnName, ColumnRef, IrError, OutputColumn,
    OutputSchema, RelationalExpression, ScalarExpression, SqlType, aggregate_schema,
};

use super::analyze::{ColumnBinding, Names};
use super::functions::{Duplicates, aggregate_named, supported_aggregates};
use super::integer::{ColumnSource, NumberForm, ProjectionType};
use super::rewrite::unwrap_nested;
use super::scope::{ColumnForm, FromScope};
use super::select::Clause;
use super::{Lowerer, Result};

pub(super) const GROUPING_CLAUSES: &[Clause<Select>] =
    &[("HAVING", |select, _| select.having.as_ref().map(Spanned::span))];

// PostgreSQL: SELECT DISTINCT matches ORDER BY before eliminating duplicate-insensitive
// modifiers and numeric relabels introduced by JOIN USING.
#[derive(Debug)]
struct ArgumentForm {
    distinct: bool,
    column: ColumnForm,
    number: NumberForm,
    modifier: Option<sqlws_ir::NumericTypmod>,
}

impl ArgumentForm {
    fn matches(&self, other: &Self) -> bool {
        self.distinct == other.distinct
            && self.column == other.column
            && self.number.integer == other.number.integer
            && self.modifier == other.modifier
    }
}

#[derive(Debug)]
struct BoundAggregate {
    expression: AggregateExpression,
    form: ArgumentForm,
    /// Only a division check reads it, because the query has no value for the quotient.
    operand_only: bool,
}

#[derive(Debug, Default)]
pub(super) struct SelectAggregates {
    pre_agg_schema: Option<OutputSchema>,
    group_by: Vec<ColumnRef>,
    grouped_columns: BTreeMap<OutputColumn, ColumnForm>,
    aggregates: Vec<BoundAggregate>,
    used_output_names: BTreeSet<ColumnName>,
    bare_columns: Vec<ColumnBinding>,
    next_synthetic_id: usize,
}

impl SelectAggregates {
    pub(super) fn new(
        lowerer: &Lowerer<'_>,
        input: &RelationalExpression,
        group_by: &[Expr],
        from_scope: &FromScope,
        select_span: Span,
    ) -> Result<Self> {
        let mut aggs = Self::default();
        if group_by.is_empty() {
            return Ok(aggs);
        }
        let construct = "GROUP BY expression (only column references are supported)";
        let keys: Vec<_> = group_by
            .iter()
            .map(|expr| lowerer.require_column(expr, from_scope, construct))
            .collect::<Result<_>>()?;
        let pre_agg_schema = lowerer.plan_schema(input, select_span)?;
        for key in keys {
            let resolved = pre_agg_schema
                .resolve(&key.target)
                .map_err(|source| lowerer.ir_error(source, key.span))?;
            if aggs.grouped_columns.insert(resolved.clone(), key.form).is_some() {
                let source = IrError::DuplicateColumnName(resolved.name.clone());
                return Err(lowerer.ir_error(source, key.span));
            }
            aggs.used_output_names.insert(resolved.name.clone());
            aggs.group_by.push(key.target);
        }
        aggs.pre_agg_schema = Some(pre_agg_schema);
        Ok(aggs)
    }

    pub(super) fn is_aggregate(&self) -> bool {
        !self.group_by.is_empty() || !self.aggregates.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.aggregates.len()
    }

    /// Leaves the aggregates added since `start` out of the query.
    pub(super) fn keep_for_operands(&mut self, start: usize) {
        self.aggregates.iter_mut().skip(start).for_each(|agg| agg.operand_only = true);
    }

    /// The grouped rows with only the aggregates that `reads` accepts.
    fn group(
        &self,
        input: RelationalExpression,
        reads: impl Fn(&BoundAggregate) -> bool,
    ) -> RelationalExpression {
        let mut aggregates: Vec<_> = self.aggregates.iter().filter(|agg| reads(agg)).collect();
        // SQL: the global group needs an aggregate to emit its row.
        if self.group_by.is_empty() && aggregates.is_empty() {
            aggregates.extend(self.aggregates.first());
        }
        RelationalExpression::Aggregate {
            input: Box::new(input),
            group_by: self.group_by.clone(),
            aggregates: aggregates.into_iter().map(|agg| agg.expression.clone()).collect(),
        }
    }

    /// The rows after grouping, with the aggregates that `columns` name.
    pub(super) fn operand_rows(
        &self,
        input: RelationalExpression,
        columns: &[&ColumnRef],
    ) -> RelationalExpression {
        self.group(input, |agg| {
            columns.iter().any(|c| c.table.is_none() && c.column == agg.expression.alias)
        })
    }

    pub(super) fn output_schema(&self, input: &OutputSchema) -> Result<OutputSchema, IrError> {
        let aggregates: Vec<_> = self.aggregates.iter().map(|agg| agg.expression.clone()).collect();
        let mut output = aggregate_schema(input, &self.group_by, &aggregates)?;
        for (column, aggregate) in
            output.columns.iter_mut().skip(self.group_by.len()).zip(&self.aggregates)
        {
            if let Some(modifier) = aggregate.form.modifier {
                column.ty.typmod = Some(modifier);
            }
        }
        Ok(output)
    }

    pub(super) fn result_type(&self, column: &ColumnRef) -> Option<ProjectionType> {
        if column.table.is_some() {
            return None;
        }
        self.aggregates.iter().find(|agg| agg.expression.alias == column.column).map(|agg| {
            let number = agg.form.number.aggregated(agg.expression.op.func);
            ProjectionType {
                typmod: agg.form.modifier,
                source: ColumnSource { number, ..ColumnSource::default() },
            }
        })
    }

    pub(super) fn record_column(&mut self, column: ColumnBinding) {
        self.bare_columns.push(column);
    }

    pub(super) fn aggregate(
        &mut self,
        lowerer: &Lowerer<'_>,
        func: &Function,
        alias: Option<&ColumnName>,
        from_scope: &FromScope,
    ) -> Result<ScalarExpression> {
        let (op, form) = lower_aggregate_call(lowerer, func, from_scope)?;
        Ok(self.add_aggregate(op, form, alias))
    }

    pub(super) fn order_aggregate(
        &mut self,
        lowerer: &Lowerer<'_>,
        func: &Function,
        from_scope: &FromScope,
        input: &OutputSchema,
    ) -> Result<ScalarExpression> {
        let (op, form) = lower_aggregate_call(lowerer, func, from_scope)?;
        let resolved = resolved_op(&op, input);
        let existing = self.aggregates.iter_mut().find(|agg| {
            agg.form.matches(&form) && resolved_op(&agg.expression.op, input) == resolved
        });
        let Some(agg) = existing else { return Ok(self.add_aggregate(op, form, None)) };
        agg.operand_only = false;
        Ok(ScalarExpression::Column(ColumnRef::unqualified(agg.expression.alias.clone())))
    }

    fn add_aggregate(
        &mut self,
        op: AggOp,
        form: ArgumentForm,
        alias: Option<&ColumnName>,
    ) -> ScalarExpression {
        let output_name = match alias {
            Some(alias) if self.used_output_names.insert(alias.clone()) => alias.clone(),
            Some(_) | None => self.synthetic_name(),
        };
        let expression = AggregateExpression { op, alias: output_name.clone() };
        self.aggregates.push(BoundAggregate { expression, form, operand_only: false });
        ScalarExpression::Column(ColumnRef::unqualified(output_name))
    }

    pub(super) fn finish(
        &self,
        lowerer: &Lowerer<'_>,
        input: RelationalExpression,
        select_span: Span,
    ) -> Result<RelationalExpression> {
        let pre_agg_schema = match &self.pre_agg_schema {
            Some(schema) => schema,
            None => &lowerer.plan_schema(&input, select_span)?,
        };
        for ColumnBinding { target, form, span, .. } in &self.bare_columns {
            let resolved =
                pre_agg_schema.resolve(target).map_err(|source| lowerer.ir_error(source, *span))?;
            // PostgreSQL: A grouped column permits a relabel of that column. Grouping by the
            // relabeled expression alone does not group the original column.
            let grouped = self.grouped_columns.get(resolved);
            if !grouped.is_some_and(|key| *key == ColumnForm::Direct || key == form) {
                let construct = format!("ungrouped column `{}` in aggregate query", target.column);
                return Err(lowerer.unsupported(construct, *span));
            }
        }
        Ok(self.group(input, |agg| !agg.operand_only))
    }

    fn synthetic_name(&mut self) -> ColumnName {
        loop {
            let candidate = ColumnName::new(format!("__agg_{}", self.next_synthetic_id));
            self.next_synthetic_id += 1;
            if self.used_output_names.insert(candidate.clone()) {
                return candidate;
            }
        }
    }
}

pub(super) fn counted_column<'s>(
    lowerer: &Lowerer<'_>,
    func: &Function,
    from_scope: &FromScope,
    input: &'s OutputSchema,
) -> Result<Option<&'s OutputColumn>> {
    let (op, _) = lower_aggregate_call(lowerer, func, from_scope)?;
    if op.func != AggFunc::Count {
        return Err(lowerer.unsupported("ratio requires COUNT", func.span()));
    }
    op.column()
        .map(|key| input.resolve(key).map_err(|e| lowerer.ir_error(e, func.span())))
        .transpose()
}

fn lower_aggregate_call(
    lowerer: &Lowerer<'_>,
    func: &Function,
    from_scope: &FromScope,
) -> Result<(AggOp, ArgumentForm)> {
    let func_span = func.span();
    lowerer.reject_clock_function(func, func_span)?;
    lowerer.reject_call_modifiers(func, "aggregate FILTER clause")?;
    let ident = lowerer.single_ident(&func.name, "qualified function name")?;
    let name = lowerer.dialect.normalize(ident);
    if ident.quote_style.is_some() && name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return Err(lowerer.unsupported(format!("function `{}`", func.name), func_span));
    }
    let Some((agg_func, duplicates)) = aggregate_named(&name) else {
        let construct = format!(
            "function `{}` (only {} are supported)",
            func.name,
            supported_aggregates(lowerer.dialect)
        );
        return Err(lowerer.unsupported(construct, func_span));
    };
    if !lowerer.dialect.accepts_aggregate(agg_func) {
        return Err(
            lowerer.unsupported(format!("{} result type or overflow", agg_func.name()), func_span)
        );
    }
    let argument = single_argument(lowerer, &func.args, func_span)?;
    let (arg, form) = aggregate_argument(lowerer, agg_func, &argument, func_span, from_scope)?;
    let duplicates = if arg == AggArg::Star { Duplicates::Rejected } else { duplicates };
    let distinct = match (argument.treatment, duplicates) {
        (None, _)
        | (Some(DuplicateTreatment::All), Duplicates::AllOnly | Duplicates::Counted)
        | (Some(_), Duplicates::Ignored) => false,
        (Some(DuplicateTreatment::Distinct), Duplicates::Counted) => true,
        (Some(_), Duplicates::Rejected | Duplicates::AllOnly) => {
            return Err(lowerer.unsupported("aggregate DISTINCT/ALL modifier", func_span));
        }
    };
    Ok((AggOp { func: agg_func, arg, distinct }, form))
}

fn aggregate_argument(
    lowerer: &Lowerer<'_>,
    func: AggFunc,
    argument: &Argument<'_>,
    func_span: Span,
    from_scope: &FromScope,
) -> Result<(AggArg, ArgumentForm)> {
    let name = func.name();
    let form = |column, number: NumberForm, modifier| ArgumentForm {
        distinct: argument.treatment == Some(DuplicateTreatment::Distinct),
        column,
        number,
        modifier,
    };
    let problem = match argument.expr {
        FunctionArgExpr::Expr(expr) => {
            let expr = unwrap_nested(expr);
            let Some(column) = lowerer.bind_column(expr, Names::Local(from_scope))? else {
                let nested = matches!(expr, Expr::Function(_));
                let construct =
                    if nested { "nested aggregate inside" } else { "non-column argument to" };
                return Err(lowerer.unsupported(format!("{construct} {name}"), expr.span()));
            };
            let bound = lowerer.bound_column(&column, from_scope)?;
            if func.orders_values() && bound.ty.sql == SqlType::Text {
                lowerer.require_collation("text ordering", argument.span)?;
            }
            let modifier = if func.orders_values()
                && !lowerer.dialect.supports(crate::dialects::Extension::EraseExtremaModifier)
            {
                bound.ty.typmod
            } else {
                None
            };
            return Ok((
                AggArg::Column(column.target),
                form(column.form, bound.source.number, modifier),
            ));
        }
        FunctionArgExpr::Wildcard if func.accepts_star() => {
            return Ok((AggArg::Star, form(ColumnForm::Direct, NumberForm::COLUMN, None)));
        }
        FunctionArgExpr::QualifiedWildcard(_) if func.accepts_star() => "qualified wildcard in",
        FunctionArgExpr::WildcardWithOptions(_) if func.accepts_star() => "wildcard modifier in",
        FunctionArgExpr::Wildcard
        | FunctionArgExpr::QualifiedWildcard(_)
        | FunctionArgExpr::WildcardWithOptions(_) => "wildcard in",
    };
    Err(lowerer.unsupported_or(format!("{problem} {name}"), argument.span, func_span))
}

struct Argument<'f> {
    expr: &'f FunctionArgExpr,
    span: Span,
    treatment: Option<DuplicateTreatment>,
}

fn single_argument<'f>(
    lowerer: &Lowerer<'_>,
    args: &'f FunctionArguments,
    func_span: Span,
) -> Result<Argument<'f>> {
    let FunctionArgumentList { duplicate_treatment, args, clauses } = match args {
        FunctionArguments::List(list) => list,
        FunctionArguments::None => {
            return Err(lowerer.unsupported("aggregate without arguments", func_span));
        }
        FunctionArguments::Subquery(subquery) => {
            let construct = "subquery in aggregate argument";
            return Err(lowerer.unsupported_or(construct, subquery.span(), func_span));
        }
    };
    if !clauses.is_empty() {
        return Err(lowerer.unsupported("clause inside aggregate argument list", func_span));
    }
    let [argument] = args.as_slice() else {
        return Err(lowerer.unsupported("aggregate requires exactly one argument", func_span));
    };
    match argument {
        FunctionArg::Unnamed(expr) => {
            Ok(Argument { expr, span: argument.span(), treatment: *duplicate_treatment })
        }
        FunctionArg::Named { .. } | FunctionArg::ExprNamed { .. } => {
            Err(lowerer.unsupported_or("named aggregate argument", argument.span(), func_span))
        }
    }
}

fn resolved_op(op: &AggOp, input: &OutputSchema) -> AggOp {
    let mut resolved = op.clone();
    if let AggArg::Column(column) = &mut resolved.arg
        && let Ok(source) = input.resolve(column)
    {
        column.table.clone_from(&source.qualifier);
    }
    resolved
}
