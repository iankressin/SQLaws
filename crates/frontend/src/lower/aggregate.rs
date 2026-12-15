use std::collections::BTreeSet;

use sqlparser::ast::{
    DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, Spanned,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    AggOp, AggregateExpression, ColumnName, ColumnRef, IrError, OutputColumn, OutputSchema,
    RelationalExpression, ScalarExpression, validate_plan,
};

use super::scope::FromScope;
use super::{Lowerer, Result, normalize_ident};

#[derive(Debug)]
pub(super) struct SelectAggregates {
    pre_agg_schema: Option<OutputSchema>,
    group_by: Vec<ColumnRef>,
    grouped_columns: BTreeSet<OutputColumn>,
    aggregates: Vec<AggregateExpression>,
    used_output_names: BTreeSet<ColumnName>,
    bare_columns: Vec<(ColumnRef, Span)>,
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
        if group_by.is_empty() {
            return Ok(Self {
                pre_agg_schema: None,
                group_by: Vec::new(),
                grouped_columns: BTreeSet::new(),
                aggregates: Vec::new(),
                used_output_names: BTreeSet::new(),
                bare_columns: Vec::new(),
                next_synthetic_id: 0,
            });
        }
        let group_by: Vec<_> = group_by
            .iter()
            .map(|expr| group_by_column(lowerer, expr, from_scope))
            .collect::<Result<_>>()?;
        let pre_agg_schema = validate_plan(lowerer.catalog, input)
            .map_err(|source| lowerer.ir_error(source, select_span))?;
        let mut grouped_columns = BTreeSet::new();
        let mut used_output_names = BTreeSet::new();
        for (col_ref, span) in &group_by {
            let resolved = pre_agg_schema
                .resolve(col_ref)
                .map_err(|source| lowerer.ir_error(source, *span))?;
            if !grouped_columns.insert(resolved.clone()) {
                return Err(
                    lowerer.ir_error(IrError::DuplicateColumnName(resolved.name.clone()), *span)
                );
            }
            used_output_names.insert(resolved.name.clone());
        }
        Ok(Self {
            pre_agg_schema: Some(pre_agg_schema),
            group_by: group_by.into_iter().map(|(col_ref, _)| col_ref).collect(),
            grouped_columns,
            aggregates: Vec::new(),
            used_output_names,
            bare_columns: Vec::new(),
            next_synthetic_id: 0,
        })
    }

    pub(super) fn is_aggregate(&self) -> bool {
        !self.group_by.is_empty() || !self.aggregates.is_empty()
    }

    pub(super) fn record_column(&mut self, col_ref: ColumnRef, span: Span) {
        self.bare_columns.push((col_ref, span));
    }

    pub(super) fn aggregate(
        &mut self,
        lowerer: &Lowerer<'_>,
        func: &Function,
        alias: Option<&ColumnName>,
        from_scope: &FromScope,
    ) -> Result<ScalarExpression> {
        let op = lower_aggregate_call(lowerer, func, from_scope)?;
        Ok(self.add_aggregate(op, alias))
    }

    pub(super) fn order_aggregate(
        &mut self,
        lowerer: &Lowerer<'_>,
        func: &Function,
        from_scope: &FromScope,
        input: &OutputSchema,
    ) -> Result<ScalarExpression> {
        let op = lower_aggregate_call(lowerer, func, from_scope)?;
        let resolved = resolved_op(&op, input);
        if let Some(agg) =
            self.aggregates.iter().find(|agg| resolved_op(&agg.op, input) == resolved)
        {
            return Ok(ScalarExpression::Column(ColumnRef::unqualified(agg.alias.clone())));
        }
        Ok(self.add_aggregate(op, None))
    }

    fn add_aggregate(&mut self, op: AggOp, alias: Option<&ColumnName>) -> ScalarExpression {
        let output_name = match alias {
            Some(alias) if self.used_output_names.insert(alias.clone()) => alias.clone(),
            Some(_) | None => self.synthetic_name(),
        };
        self.aggregates.push(AggregateExpression { op, alias: output_name.clone() });
        ScalarExpression::Column(ColumnRef::unqualified(output_name))
    }

    pub(super) fn finish(
        self,
        lowerer: &Lowerer<'_>,
        input: RelationalExpression,
        select_span: Span,
    ) -> Result<RelationalExpression> {
        let pre_agg_schema = match self.pre_agg_schema {
            Some(schema) => schema,
            None => validate_plan(lowerer.catalog, &input)
                .map_err(|source| lowerer.ir_error(source, select_span))?,
        };
        for (col_ref, span) in self.bare_columns {
            let resolved = pre_agg_schema
                .resolve(&col_ref)
                .map_err(|source| lowerer.ir_error(source, span))?;
            if !self.grouped_columns.contains(resolved) {
                let construct = format!("ungrouped column `{}` in aggregate query", col_ref.column);
                return Err(lowerer.unsupported(construct, span));
            }
        }
        Ok(RelationalExpression::Aggregate {
            input: Box::new(input),
            group_by: self.group_by,
            aggregates: self.aggregates,
        })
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

fn group_by_column(
    lowerer: &Lowerer<'_>,
    expr: &Expr,
    from_scope: &FromScope,
) -> Result<(ColumnRef, Span)> {
    match lowerer.column_ref(expr)? {
        Some(col_ref) => {
            let resolved = from_scope
                .resolve_ref(col_ref)
                .map_err(|source| lowerer.ir_error(source, expr.span()))?;
            Ok((resolved, expr.span()))
        }
        None => Err(lowerer.unsupported(
            "GROUP BY expression (only column references are supported)",
            expr.span(),
        )),
    }
}

fn lower_aggregate_call(
    lowerer: &Lowerer<'_>,
    func: &Function,
    from_scope: &FromScope,
) -> Result<AggOp> {
    let Function {
        name,
        uses_odbc_syntax,
        parameters,
        args,
        within_group,
        filter,
        null_treatment,
        over,
    } = func;
    let func_span = func.span();
    lowerer.reject_clock_function(func, func_span)?;
    let has_parameters = match parameters {
        FunctionArguments::None => false,
        FunctionArguments::Subquery(_) | FunctionArguments::List(_) => true,
    };
    let clauses = [
        ((*uses_odbc_syntax).then_some(func_span), "ODBC function syntax"),
        (over.is_some().then_some(func_span), "window function (OVER)"),
        (filter.is_some().then_some(func_span), "aggregate FILTER clause"),
        ((!within_group.is_empty()).then_some(func_span), "WITHIN GROUP clause"),
        (null_treatment.is_some().then_some(func_span), "IGNORE/RESPECT NULLS clause"),
        (has_parameters.then_some(func_span), "parametric function"),
    ];
    lowerer.reject_clauses(func_span, clauses)?;
    let ident = lowerer.single_ident(name, "qualified function name")?;
    let lower_argument = match normalize_ident(ident).as_str() {
        "count" => lower_count_arg,
        "sum" => lower_sum_arg,
        "avg" => lower_avg_arg,
        _ => {
            let construct = format!("function `{name}` (only COUNT, SUM and AVG are supported)");
            return Err(lowerer.unsupported(construct, func_span));
        }
    };
    let (argument, span, treatment) = single_argument(lowerer, args, func_span)?;
    let op = lower_argument(lowerer, argument, span, func_span, from_scope)?;
    let Some(treatment) = treatment else { return Ok(op) };
    if treatment == DuplicateTreatment::All && matches!(op, AggOp::Avg(_)) {
        return Ok(op);
    }
    let AggOp::CountColumn(column) = op else {
        return Err(lowerer.unsupported("aggregate DISTINCT/ALL modifier", func_span));
    };
    Ok(match treatment {
        DuplicateTreatment::All => AggOp::CountColumn(column),
        DuplicateTreatment::Distinct => AggOp::CountDistinct(column),
    })
}

fn single_argument<'f>(
    lowerer: &Lowerer<'_>,
    args: &'f FunctionArguments,
    func_span: Span,
) -> Result<(&'f FunctionArgExpr, Span, Option<DuplicateTreatment>)> {
    let FunctionArgumentList { duplicate_treatment, args, clauses } = match args {
        FunctionArguments::List(list) => list,
        FunctionArguments::None => {
            return Err(lowerer.unsupported("aggregate without arguments", func_span));
        }
        FunctionArguments::Subquery(subquery) => {
            return Err(lowerer.unsupported_or(
                "subquery in aggregate argument",
                subquery.span(),
                func_span,
            ));
        }
    };
    if !clauses.is_empty() {
        return Err(lowerer.unsupported("clause inside aggregate argument list", func_span));
    }
    let [argument] = args.as_slice() else {
        return Err(lowerer.unsupported("aggregate requires exactly one argument", func_span));
    };
    match argument {
        FunctionArg::Unnamed(arg_expr) => Ok((arg_expr, argument.span(), *duplicate_treatment)),
        FunctionArg::Named { .. } | FunctionArg::ExprNamed { .. } => {
            Err(lowerer.unsupported_or("named aggregate argument", argument.span(), func_span))
        }
    }
}

fn lower_count_arg(
    lowerer: &Lowerer<'_>,
    arg: &FunctionArgExpr,
    arg_span: Span,
    func_span: Span,
    from_scope: &FromScope,
) -> Result<AggOp> {
    match arg {
        FunctionArgExpr::Wildcard => Ok(AggOp::CountStar),
        FunctionArgExpr::Expr(expr) => {
            Ok(AggOp::CountColumn(argument_column(lowerer, expr, "COUNT", from_scope)?))
        }
        FunctionArgExpr::QualifiedWildcard(_) => {
            Err(lowerer.unsupported_or("qualified wildcard in COUNT", arg_span, func_span))
        }
        FunctionArgExpr::WildcardWithOptions(_) => {
            Err(lowerer.unsupported_or("wildcard modifier in COUNT", arg_span, func_span))
        }
    }
}

fn lower_sum_arg(
    lowerer: &Lowerer<'_>,
    arg: &FunctionArgExpr,
    arg_span: Span,
    func_span: Span,
    from_scope: &FromScope,
) -> Result<AggOp> {
    match arg {
        FunctionArgExpr::Expr(expr) => {
            Ok(AggOp::Sum(argument_column(lowerer, expr, "SUM", from_scope)?))
        }
        FunctionArgExpr::Wildcard
        | FunctionArgExpr::QualifiedWildcard(_)
        | FunctionArgExpr::WildcardWithOptions(_) => {
            Err(lowerer.unsupported_or("wildcard in SUM", arg_span, func_span))
        }
    }
}

fn lower_avg_arg(
    lowerer: &Lowerer<'_>,
    arg: &FunctionArgExpr,
    arg_span: Span,
    func_span: Span,
    from_scope: &FromScope,
) -> Result<AggOp> {
    let FunctionArgExpr::Expr(expr) = arg else {
        return Err(lowerer.unsupported_or("wildcard in AVG", arg_span, func_span));
    };
    Ok(AggOp::Avg(argument_column(lowerer, expr, "AVG", from_scope)?))
}

fn argument_column(
    lowerer: &Lowerer<'_>,
    expr: &Expr,
    fn_name: &str,
    from_scope: &FromScope,
) -> Result<ColumnRef> {
    if let Some(col_ref) = lowerer.column_ref(expr)? {
        return from_scope
            .resolve_ref(col_ref)
            .map_err(|source| lowerer.ir_error(source, expr.span()));
    }
    let problem = if let Expr::Function(_) = expr {
        "nested aggregate inside"
    } else {
        "non-column argument to"
    };
    Err(lowerer.unsupported(format!("{problem} {fn_name}"), expr.span()))
}

fn resolved_op(op: &AggOp, input: &OutputSchema) -> AggOp {
    let mut resolved = op.clone();
    let column = match &mut resolved {
        AggOp::CountStar => return resolved,
        AggOp::CountColumn(column)
        | AggOp::CountDistinct(column)
        | AggOp::Sum(column)
        | AggOp::Avg(column) => column,
    };
    if let Ok(source) = input.resolve(column) {
        column.table.clone_from(&source.qualifier);
    }
    resolved
}
