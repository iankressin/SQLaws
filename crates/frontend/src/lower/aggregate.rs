use std::collections::{BTreeMap, BTreeSet};

use sqlparser::ast::{
    DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, Spanned,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    AggArg, AggFunc, AggOp, AggregateExpression, ColumnName, ColumnRef, IrError, OutputColumn,
    OutputSchema, RelationalExpression, ScalarExpression, SqlType, validate_plan,
};

use super::expr::unwrap_nested;
use super::scope::{ColumnForm, FromScope};
use super::{Lowerer, Result, normalize_ident};

#[derive(Debug, Eq, PartialEq)]
struct ArgumentForm {
    distinct: bool,
    column: ColumnForm,
}

#[derive(Debug)]
struct BoundAggregate {
    expression: AggregateExpression,
    form: ArgumentForm,
}

#[derive(Debug)]
pub(super) struct SelectAggregates {
    pre_agg_schema: Option<OutputSchema>,
    group_by: Vec<ColumnRef>,
    grouped_columns: BTreeMap<OutputColumn, ColumnForm>,
    aggregates: Vec<BoundAggregate>,
    used_output_names: BTreeSet<ColumnName>,
    bare_columns: Vec<(ColumnRef, Span, ColumnForm)>,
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
                grouped_columns: BTreeMap::new(),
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
        let mut grouped_columns = BTreeMap::new();
        let mut used_output_names = BTreeSet::new();
        for (col_ref, span, form) in &group_by {
            let resolved = pre_agg_schema
                .resolve(col_ref)
                .map_err(|source| lowerer.ir_error(source, *span))?;
            if grouped_columns.insert(resolved.clone(), *form).is_some() {
                return Err(
                    lowerer.ir_error(IrError::DuplicateColumnName(resolved.name.clone()), *span)
                );
            }
            used_output_names.insert(resolved.name.clone());
        }
        Ok(Self {
            pre_agg_schema: Some(pre_agg_schema),
            group_by: group_by.into_iter().map(|(col_ref, _, _)| col_ref).collect(),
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

    pub(super) fn record_column(&mut self, col_ref: ColumnRef, span: Span, form: ColumnForm) {
        self.bare_columns.push((col_ref, span, form));
    }

    pub(super) fn aggregate(
        &mut self,
        lowerer: &Lowerer<'_>,
        func: &Function,
        alias: Option<&ColumnName>,
        from_scope: &FromScope,
    ) -> Result<ScalarExpression> {
        let op = lower_aggregate_call(lowerer, func, from_scope)?;
        let form = argument_form(lowerer, func, from_scope)?;
        Ok(self.add_aggregate(op, form, alias))
    }

    pub(super) fn order_aggregate(
        &mut self,
        lowerer: &Lowerer<'_>,
        func: &Function,
        from_scope: &FromScope,
        input: &OutputSchema,
    ) -> Result<ScalarExpression> {
        let op = lower_aggregate_call(lowerer, func, from_scope)?;
        let form = argument_form(lowerer, func, from_scope)?;
        let resolved = resolved_op(&op, input);
        if let Some(agg) = self
            .aggregates
            .iter()
            .find(|agg| agg.form == form && resolved_op(&agg.expression.op, input) == resolved)
        {
            return Ok(ScalarExpression::Column(ColumnRef::unqualified(
                agg.expression.alias.clone(),
            )));
        }
        Ok(self.add_aggregate(op, form, None))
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
        self.aggregates.push(BoundAggregate { expression, form });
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
        for (col_ref, span, form) in self.bare_columns {
            let resolved = pre_agg_schema
                .resolve(&col_ref)
                .map_err(|source| lowerer.ir_error(source, span))?;
            // A grouped column permits a relabel of that column. Grouping by the
            // relabeled expression alone does not group the original column.
            if !self
                .grouped_columns
                .get(resolved)
                .is_some_and(|key| *key == ColumnForm::Direct || *key == form)
            {
                let construct = format!("ungrouped column `{}` in aggregate query", col_ref.column);
                return Err(lowerer.unsupported(construct, span));
            }
        }
        Ok(RelationalExpression::Aggregate {
            input: Box::new(input),
            group_by: self.group_by,
            aggregates: self.aggregates.into_iter().map(|agg| agg.expression).collect(),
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
) -> Result<(ColumnRef, Span, ColumnForm)> {
    match lowerer.column_ref(expr)? {
        Some(col_ref) => {
            let form = from_scope.column_form(&col_ref);
            let resolved = from_scope
                .resolve_ref(col_ref)
                .map_err(|source| lowerer.ir_error(source, expr.span()))?;
            Ok((resolved, expr.span(), form))
        }
        None => Err(lowerer.unsupported(
            "GROUP BY expression (only column references are supported)",
            expr.span(),
        )),
    }
}

// SELECT DISTINCT matches ORDER BY before eliminating duplicate-insensitive
// modifiers and numeric relabels introduced by JOIN USING.
fn argument_form(
    lowerer: &Lowerer<'_>,
    func: &Function,
    from_scope: &FromScope,
) -> Result<ArgumentForm> {
    let argument = single_argument(lowerer, &func.args, func.span())?;
    let column = if let FunctionArgExpr::Expr(expr) = argument.expr
        && let Some(name) = lowerer.column_ref(unwrap_nested(expr))?
    {
        from_scope.column_form(&name)
    } else {
        ColumnForm::Direct
    };
    let distinct = argument.treatment == Some(DuplicateTreatment::Distinct);
    Ok(ArgumentForm { distinct, column })
}

/// How an aggregate treats an `ALL` or `DISTINCT` modifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Duplicates {
    Rejected,
    AllOnly,
    Counted,
    // The extremum of a group is the same with or without its duplicates.
    Ignored,
}

struct AggregateFunction {
    func: AggFunc,
    duplicates: Duplicates,
}

const AGGREGATES: &[AggregateFunction] = &[
    AggregateFunction { func: AggFunc::Count, duplicates: Duplicates::Counted },
    AggregateFunction { func: AggFunc::Sum, duplicates: Duplicates::Rejected },
    AggregateFunction { func: AggFunc::Avg, duplicates: Duplicates::AllOnly },
    AggregateFunction { func: AggFunc::Min, duplicates: Duplicates::Ignored },
    AggregateFunction { func: AggFunc::Max, duplicates: Duplicates::Ignored },
];

fn supported_aggregates() -> String {
    let names: Vec<_> = AGGREGATES.iter().map(|def| def.func.name()).collect();
    match names.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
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
    let wanted = normalize_ident(ident);
    let Some(def) = AGGREGATES.iter().find(|def| def.func.name().eq_ignore_ascii_case(&wanted))
    else {
        let construct =
            format!("function `{name}` (only {} are supported)", supported_aggregates());
        return Err(lowerer.unsupported(construct, func_span));
    };
    let argument = single_argument(lowerer, args, func_span)?;
    let arg = aggregate_argument(lowerer, def.func, &argument, func_span, from_scope)?;
    let duplicates = if arg == AggArg::Star { Duplicates::Rejected } else { def.duplicates };
    let distinct = match (argument.treatment, duplicates) {
        (None, _)
        | (Some(DuplicateTreatment::All), Duplicates::AllOnly | Duplicates::Counted)
        | (Some(_), Duplicates::Ignored) => false,
        (Some(DuplicateTreatment::Distinct), Duplicates::Counted) => true,
        (Some(_), Duplicates::Rejected | Duplicates::AllOnly) => {
            return Err(lowerer.unsupported("aggregate DISTINCT/ALL modifier", func_span));
        }
    };
    if def.func.orders_values()
        && let AggArg::Column(column) = &arg
        && from_scope
            .bound(column)
            .map_err(|source| lowerer.ir_error(source, argument.span))?
            .ty
            .sql
            == SqlType::Text
    {
        lowerer.require_text_order(argument.span)?;
    }
    Ok(AggOp { func: def.func, arg, distinct })
}

fn aggregate_argument(
    lowerer: &Lowerer<'_>,
    func: AggFunc,
    argument: &Argument<'_>,
    func_span: Span,
    from_scope: &FromScope,
) -> Result<AggArg> {
    let name = func.name();
    let problem = match argument.expr {
        FunctionArgExpr::Expr(expr) => {
            let column = argument_column(lowerer, unwrap_nested(expr), name, from_scope)?;
            return Ok(AggArg::Column(column));
        }
        FunctionArgExpr::Wildcard if func.accepts_star() => return Ok(AggArg::Star),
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
        FunctionArg::Unnamed(expr) => {
            Ok(Argument { expr, span: argument.span(), treatment: *duplicate_treatment })
        }
        FunctionArg::Named { .. } | FunctionArg::ExprNamed { .. } => {
            Err(lowerer.unsupported_or("named aggregate argument", argument.span(), func_span))
        }
    }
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
    if let AggArg::Column(column) = &mut resolved.arg
        && let Ok(source) = input.resolve(column)
    {
        column.table.clone_from(&source.qualifier);
    }
    resolved
}
