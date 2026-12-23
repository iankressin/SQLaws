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
use super::integer::{IntegerResult, ProjectionType};
use super::rewrite::unwrap_nested;
use super::scalar::ScalarReads;
use super::scope::{ColumnForm, FromScope};
use super::{Lowerer, Result};

// PostgreSQL: SELECT DISTINCT matches ORDER BY before eliminating duplicate-insensitive
// modifiers and numeric relabels introduced by JOIN USING.
#[derive(Debug, Eq, PartialEq)]
struct ArgumentForm {
    distinct: bool,
    column: ColumnForm,
    integer: IntegerResult,
    modifier: Option<sqlws_ir::NumericTypmod>,
}

struct AggregateCall {
    op: AggOp,
    argument: Option<ColumnBinding>,
    form: ArgumentForm,
}

#[derive(Debug)]
struct BoundAggregate {
    expression: AggregateExpression,
    argument: Option<ColumnBinding>,
    form: ArgumentForm,
}

#[derive(Debug, Default)]
pub(super) struct SelectAggregates {
    pre_agg_schema: Option<OutputSchema>,
    group_by: Vec<ColumnRef>,
    scalars: Vec<ColumnRef>,
    grouped_columns: BTreeMap<OutputColumn, ColumnForm>,
    aggregates: Vec<BoundAggregate>,
    used_output_names: BTreeSet<ColumnName>,
    has_having: bool,
    bare_columns: Vec<ColumnBinding>,
    next_synthetic_id: usize,
}

impl SelectAggregates {
    pub(super) fn new(
        lowerer: &Lowerer<'_>,
        input: &RelationalExpression,
        select: &Select,
        group_by: &[Expr],
        from_scope: &FromScope,
    ) -> Result<Self> {
        let mut aggs = Self { has_having: select.having.is_some(), ..Self::default() };
        if group_by.is_empty() {
            return Ok(aggs);
        }
        let construct = "GROUP BY expression (only column references are supported)";
        let keys: Vec<_> = group_by
            .iter()
            .map(|expr| lowerer.require_column(expr, from_scope, construct))
            .collect::<Result<_>>()?;
        let pre_agg_schema = lowerer.plan_schema(input, select.span())?;
        for key in keys {
            let target = lowerer.plain_column(&key)?;
            let resolved = pre_agg_schema
                .resolve(&target)
                .map_err(|source| lowerer.ir_error(source, key.span))?;
            if aggs.grouped_columns.insert(resolved.clone(), key.form).is_some() {
                let source = IrError::DuplicateColumnName(key.reference.column);
                return Err(lowerer.ir_error(source, key.span));
            }
            aggs.used_output_names.insert(resolved.name.clone());
            aggs.group_by.push(target);
        }
        aggs.pre_agg_schema = Some(pre_agg_schema);
        Ok(aggs)
    }

    /// Aggregates over `keys` that the query itself does not group by, so it cannot select them.
    pub(super) fn keyed(keys: Vec<ColumnRef>) -> Self {
        let used_output_names = keys.iter().map(|key| key.column.clone()).collect();
        Self { group_by: keys, used_output_names, ..Self::default() }
    }

    /// Lets the select list read scalar subqueries, which have one value for each group.
    pub(super) fn read_scalars(&mut self, reads: ScalarReads) {
        self.used_output_names.extend(reads.columns.iter().map(|read| read.column.clone()));
        self.scalars = reads.columns;
        self.bare_columns.extend(reads.outer_keys);
    }

    pub(super) fn expressions(&self) -> impl Iterator<Item = &AggregateExpression> {
        self.aggregates.iter().map(|agg| &agg.expression)
    }

    pub(super) fn is_aggregate(&self) -> bool {
        self.has_having || !self.group_by.is_empty() || !self.aggregates.is_empty()
    }

    fn planned(&self) -> Vec<AggregateExpression> {
        // SQL: HAVING without GROUP BY makes the whole input one group, even with no aggregate.
        if self.group_by.is_empty() && self.aggregates.is_empty() {
            let alias = ColumnName::new("__agg_0");
            return vec![AggregateExpression { op: AggOp::count_star(), alias }];
        }
        self.expressions().cloned().collect()
    }

    pub(super) fn output_schema(&self, input: &OutputSchema) -> Result<OutputSchema, IrError> {
        let keys = [self.group_by.as_slice(), &self.scalars].concat();
        let mut output = aggregate_schema(input, &keys, &self.planned())
            .map_err(|source| self.name_as_written(source))?;
        for (column, aggregate) in output.columns.iter_mut().skip(keys.len()).zip(&self.aggregates)
        {
            if let Some(modifier) = aggregate.form.modifier {
                column.ty.typmod = Some(modifier);
            }
        }
        Ok(output)
    }

    fn name_as_written(&self, source: IrError) -> IrError {
        let IrError::UnsupportedAggregateArgument { op, ty } = source else { return source };
        let refused = self.aggregates.iter().find(|agg| agg.expression.op == op);
        let written = refused.and_then(|agg| agg.argument.as_ref());
        let arg = written.map_or(op.arg, |column| AggArg::Column(column.reference.clone()));
        IrError::UnsupportedAggregateArgument { op: AggOp { arg, ..op }, ty }
    }

    pub(super) fn result_type(&self, column: &ColumnRef) -> Option<ProjectionType> {
        if column.table.is_some() {
            return None;
        }
        self.aggregates.iter().find(|agg| agg.expression.alias == column.column).map(|agg| {
            ProjectionType {
                integer: agg.form.integer.aggregated(agg.expression.op.func),
                typmod: agg.form.modifier,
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
        let call = lower_aggregate_call(lowerer, func, from_scope)?;
        Ok(ScalarExpression::Column(self.add_aggregate(call, alias)))
    }

    pub(super) fn order_aggregate(
        &mut self,
        lowerer: &Lowerer<'_>,
        func: &Function,
        from_scope: &FromScope,
        input: &OutputSchema,
    ) -> Result<ColumnRef> {
        let call = lower_aggregate_call(lowerer, func, from_scope)?;
        let resolved = resolved_op(&call.op, input);
        let existing = self.aggregates.iter().find(|agg| {
            agg.form == call.form && resolved_op(&agg.expression.op, input) == resolved
        });
        let Some(agg) = existing else { return Ok(self.add_aggregate(call, None)) };
        Ok(ColumnRef::unqualified(agg.expression.alias.clone()))
    }

    fn add_aggregate(
        &mut self,
        AggregateCall { op, argument, form }: AggregateCall,
        alias: Option<&ColumnName>,
    ) -> ColumnRef {
        let output_name = match alias {
            Some(alias) if self.used_output_names.insert(alias.clone()) => alias.clone(),
            Some(_) | None => self.synthetic_name(),
        };
        let expression = AggregateExpression { op, alias: output_name.clone() };
        self.aggregates.push(BoundAggregate { expression, argument, form });
        ColumnRef::unqualified(output_name)
    }

    pub(super) fn finish(
        mut self,
        lowerer: &Lowerer<'_>,
        input: RelationalExpression,
        select_span: Span,
    ) -> Result<RelationalExpression> {
        let pre_agg_schema = match self.pre_agg_schema.take() {
            Some(schema) => schema,
            None => lowerer.plan_schema(&input, select_span)?,
        };
        for column in &self.bare_columns {
            self.require_grouped(lowerer, column, &pre_agg_schema)?;
        }
        if self.group_by.is_empty() {
            self.scalars.clear();
        }
        self.output_schema(&pre_agg_schema)
            .map_err(|source| lowerer.ir_error(source, select_span))?;
        let aggregates = self.planned();
        let mut group_by = self.group_by;
        group_by.extend(self.scalars);
        Ok(RelationalExpression::Aggregate { input: Box::new(input), group_by, aggregates })
    }

    pub(super) fn require_grouped(
        &self,
        lowerer: &Lowerer<'_>,
        column: &ColumnBinding,
        input: &OutputSchema,
    ) -> Result<()> {
        let target = lowerer.plain_column(column)?;
        let ColumnBinding { reference, form, span, .. } = column;
        let resolved = input.resolve(&target).map_err(|source| lowerer.ir_error(source, *span))?;
        // PostgreSQL: A grouped column permits a relabel of that column. Grouping by the
        // relabeled expression alone does not group the original column.
        let grouped = self.grouped_columns.get(resolved);
        if !grouped.is_some_and(|key| *key == ColumnForm::Direct || key == form) {
            let construct = format!("ungrouped column `{}` in aggregate query", reference.column);
            return Err(lowerer.unsupported(construct, *span));
        }
        Ok(())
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
    let AggregateCall { op, .. } = lower_aggregate_call(lowerer, func, from_scope)?;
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
) -> Result<AggregateCall> {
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
    let (column, form) = aggregate_argument(lowerer, agg_func, &argument, func_span, from_scope)?;
    let duplicates = if column.is_none() { Duplicates::Rejected } else { duplicates };
    let distinct = match (argument.treatment, duplicates) {
        (None, _)
        | (Some(DuplicateTreatment::All), Duplicates::AllOnly | Duplicates::Counted)
        | (Some(_), Duplicates::Ignored) => false,
        (Some(DuplicateTreatment::Distinct), Duplicates::Counted) => true,
        (Some(_), Duplicates::Rejected | Duplicates::AllOnly) => {
            return Err(lowerer.unsupported("aggregate DISTINCT/ALL modifier", func_span));
        }
    };
    let arg = match &column {
        Some(key) => AggArg::Column(lowerer.plain_column(key)?),
        None => AggArg::Star,
    };
    Ok(AggregateCall { op: AggOp { func: agg_func, arg, distinct }, argument: column, form })
}

fn aggregate_argument(
    lowerer: &Lowerer<'_>,
    func: AggFunc,
    argument: &Argument<'_>,
    func_span: Span,
    from_scope: &FromScope,
) -> Result<(Option<ColumnBinding>, ArgumentForm)> {
    let name = func.name();
    let form = |column, integer: IntegerResult, modifier| ArgumentForm {
        distinct: argument.treatment == Some(DuplicateTreatment::Distinct),
        column,
        integer,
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
            let form = form(column.form, bound.integer, modifier);
            return Ok((Some(column), form));
        }
        FunctionArgExpr::Wildcard if func.accepts_star() => {
            return Ok((None, form(ColumnForm::Direct, IntegerResult::Integer, None)));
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
