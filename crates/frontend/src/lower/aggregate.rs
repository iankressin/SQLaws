mod row;

use std::collections::{BTreeMap, BTreeSet};

use sqlparser::ast::{
    DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, Select, Spanned,
};
use sqlparser::tokenizer::Span;
use sqlws_ir::{
    AggArg, AggFunc, AggOp, AggregateExpression, BinaryOp, ColumnName, ColumnRef, IrError, Literal,
    OutputColumn, OutputSchema, ProjectionItem, RelationalExpression, ScalarExpression, SqlType,
    UnaryOp, aggregate_schema, expression_type, project_schema,
};

pub(super) use self::row::RowClause;
use self::row::RowExpression;
use super::analyze::{ColumnBinding, Names, sql_type};
use super::functions::{Duplicates, aggregate_named, calls_aggregate, supported_aggregates};
use super::integer::ProjectionType;
use super::rewrite::unwrap_nested;
use super::scalar::ScalarReads;
use super::scope::{ColumnForm, FromScope};
use super::{Lowerer, Result};
use crate::Dialect;
use crate::dialects::Extension;

// PostgreSQL: SELECT DISTINCT matches ORDER BY before eliminating duplicate-insensitive
// modifiers and numeric relabels introduced by JOIN USING.
#[derive(Debug, Eq, PartialEq)]
struct AggregateForm {
    func: AggFunc,
    distinct: bool,
    argument: Option<RowExpression>,
    filter: Option<RowExpression>,
}

#[derive(Debug)]
struct AggregateCall {
    form: AggregateForm,
    distinct: bool,
    /// The argument as written, if it reads a column of the rows unchanged.
    column: Option<ColumnBinding>,
    span: Span,
}

#[derive(Debug)]
struct BoundAggregate {
    expression: AggregateExpression,
    column: Option<ColumnBinding>,
    form: AggregateForm,
    ty: ProjectionType,
}

#[derive(Debug)]
struct ComputedColumn {
    item: ProjectionItem,
    ty: ProjectionType,
}

#[derive(Debug)]
pub(super) struct SelectAggregates {
    /// The columns that the query can name.
    input: Result<OutputSchema>,
    /// The input columns, followed by the computed ones.
    rows: Result<OutputSchema>,
    computed: Vec<ComputedColumn>,
    group_by: Vec<ColumnRef>,
    scalars: Vec<ColumnRef>,
    grouped_columns: BTreeMap<OutputColumn, ColumnForm>,
    grouped_expressions: Vec<(RowExpression, ColumnRef)>,
    aggregates: Vec<BoundAggregate>,
    used_output_names: BTreeSet<ColumnName>,
    has_having: bool,
    bare_columns: Vec<ColumnBinding>,
    next_synthetic_id: usize,
}

/// The names that the grouping keys have above an aggregate whose input projects its rows.
#[derive(Debug, Default)]
pub(super) struct GroupNames {
    rows: OutputSchema,
    names: BTreeMap<usize, ColumnRef>,
}

impl GroupNames {
    pub(super) fn column(&self, column: &ColumnRef) -> ColumnRef {
        let position = self.rows.position(column).ok();
        position.and_then(|position| self.names.get(&position)).unwrap_or(column).clone()
    }

    pub(super) fn expression(&self, expr: &ScalarExpression) -> ScalarExpression {
        let Ok(expr) = expr.try_map_columns(&mut |column| {
            Ok::<_, std::convert::Infallible>(ScalarExpression::Column(self.column(column)))
        });
        expr
    }
}

impl SelectAggregates {
    /// Aggregates over the rows of `input`, which expressions read through `scope`.
    pub(super) fn new(
        lowerer: &Lowerer<'_>,
        (input, scope): (&RelationalExpression, &OutputSchema),
        select: &Select,
        group_by: &[Expr],
        from_scope: &FromScope,
    ) -> Result<Self> {
        let input = lowerer.plan_schema(input, select.span()).map(|_| scope.clone());
        let mut aggs = Self::over(input);
        aggs.has_having = select.having.is_some();
        for expr in group_by {
            aggs.group(lowerer, expr, from_scope)?;
        }
        Ok(aggs)
    }

    /// Aggregates over `keys` that the query itself does not group by, so it cannot select them.
    pub(super) fn keyed(
        lowerer: &Lowerer<'_>,
        input: &RelationalExpression,
        keys: Vec<ColumnRef>,
        span: Span,
    ) -> Self {
        let mut aggs = Self::over(lowerer.plan_schema(input, span));
        aggs.used_output_names = keys.iter().map(|key| key.column.clone()).collect();
        aggs.group_by = keys;
        aggs
    }

    fn over(input: Result<OutputSchema>) -> Self {
        Self {
            rows: input.clone(),
            input,
            computed: Vec::new(),
            group_by: Vec::new(),
            scalars: Vec::new(),
            grouped_columns: BTreeMap::new(),
            grouped_expressions: Vec::new(),
            aggregates: Vec::new(),
            used_output_names: BTreeSet::new(),
            has_having: false,
            bare_columns: Vec::new(),
            next_synthetic_id: 0,
        }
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

    fn group(&mut self, lowerer: &Lowerer<'_>, expr: &Expr, from_scope: &FromScope) -> Result<()> {
        let expressions = lowerer.dialect.supports(Extension::RowExpressions);
        let expr = if expressions { unwrap_nested(expr) } else { expr };
        if let Some(key) = lowerer.bind_column(expr, Names::Local(from_scope))? {
            let target = lowerer.plain_column(&key)?;
            let resolved = self.input()?.resolve(&target);
            let resolved = resolved.map_err(|source| lowerer.ir_error(source, key.span))?.clone();
            self.used_output_names.insert(resolved.name.clone());
            if self.grouped_columns.insert(resolved, key.form).is_some() {
                let source = IrError::DuplicateColumnName(key.reference.column);
                return Err(lowerer.ir_error(source, key.span));
            }
            return self.add_key(target);
        }
        if !expressions {
            let construct = "GROUP BY expression (only column references are supported)";
            return Err(lowerer.unsupported(construct, expr.span()));
        }
        let key = lowerer.row_expression(expr, RowClause::GroupBy, self.input()?, from_scope)?;
        if key.value.columns().is_empty() {
            return Err(lowerer.unsupported("GROUP BY position or constant", expr.span()));
        }
        let column = self.row_column(lowerer, &key.value, key.ty, expr.span())?;
        self.used_output_names.insert(column.column.clone());
        self.grouped_expressions.push((key, column.clone()));
        self.add_key(column)
    }

    fn add_key(&mut self, key: ColumnRef) -> Result<()> {
        let rows = self.rows()?;
        let position = rows.position(&key);
        if !self.group_by.iter().any(|known| rows.position(known) == position) {
            self.group_by.push(key);
        }
        Ok(())
    }

    fn input(&self) -> Result<&OutputSchema> {
        self.input.as_ref().map_err(Clone::clone)
    }

    fn rows(&self) -> Result<&OutputSchema> {
        self.rows.as_ref().map_err(Clone::clone)
    }

    /// The columns of `scope`, followed by one for each grouping expression.
    pub(super) fn grouping_scope(&self, scope: OutputSchema) -> OutputSchema {
        if self.computed.is_empty() { scope } else { self.rows.clone().unwrap_or(scope) }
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

    pub(super) fn output_schema(&self, lowerer: &Lowerer<'_>, span: Span) -> Result<OutputSchema> {
        let keys = [self.group_by.as_slice(), &self.scalars].concat();
        let mut output = aggregate_schema(self.rows()?, &keys, &self.planned())
            .map_err(|source| lowerer.ir_error(self.name_as_written(source), span))?;
        for (column, aggregate) in output.columns.iter_mut().skip(keys.len()).zip(&self.aggregates)
        {
            if let Some(modifier) = aggregate.ty.typmod {
                column.ty.typmod = Some(modifier);
            }
        }
        Ok(output)
    }

    fn name_as_written(&self, source: IrError) -> IrError {
        let IrError::UnsupportedAggregateArgument { op, ty } = source else { return source };
        let refused = self.aggregates.iter().find(|agg| agg.expression.op == op);
        let written = refused.and_then(|agg| agg.column.as_ref());
        let arg = written.map_or(op.arg, |column| AggArg::Column(column.reference.clone()));
        IrError::UnsupportedAggregateArgument { op: AggOp { arg, ..op }, ty }
    }

    pub(super) fn result_type(&self, column: &ColumnRef) -> Option<ProjectionType> {
        if column.table.is_some() {
            return None;
        }
        let aggregate = self.aggregates.iter().find(|agg| agg.expression.alias == column.column);
        let key = || self.grouped_expressions.iter().find(|(_, key)| key == column);
        aggregate.map(|agg| agg.ty).or_else(|| key().map(|(expr, _)| expr.ty))
    }

    pub(super) const fn groups_expressions(&self) -> bool {
        !self.grouped_expressions.is_empty()
    }

    /// The grouping key that `expr` repeats.
    pub(super) fn grouping_key(
        &self,
        lowerer: &Lowerer<'_>,
        expr: &Expr,
        from_scope: &FromScope,
    ) -> Option<ScalarExpression> {
        let input = self.input().ok()?;
        let row = lowerer.row_expression(expr, RowClause::GroupBy, input, from_scope).ok()?;
        let (_, key) = self.grouped_expressions.iter().find(|(key, _)| *key == row)?;
        Some(ScalarExpression::Column(key.clone()))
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
        let call = lower_aggregate_call(lowerer, func, self.input()?, from_scope)?;
        self.add_aggregate(lowerer, call, alias).map(ScalarExpression::Column)
    }

    pub(super) fn order_aggregate(
        &mut self,
        lowerer: &Lowerer<'_>,
        func: &Function,
        from_scope: &FromScope,
    ) -> Result<ColumnRef> {
        let call = lower_aggregate_call(lowerer, func, self.input()?, from_scope)?;
        let existing = self.aggregates.iter().find(|agg| agg.form == call.form);
        let Some(agg) = existing else { return self.add_aggregate(lowerer, call, None) };
        Ok(ColumnRef::unqualified(agg.expression.alias.clone()))
    }

    fn add_aggregate(
        &mut self,
        lowerer: &Lowerer<'_>,
        call: AggregateCall,
        alias: Option<&ColumnName>,
    ) -> Result<ColumnRef> {
        let arg = match (&call.form.argument, &call.form.filter, &call.column) {
            (None, None, _) => AggArg::Star,
            (Some(_), None, Some(column)) => AggArg::Column(lowerer.plain_column(column)?),
            (Some(argument), None, None) => {
                AggArg::Column(self.row_column(lowerer, &argument.value, argument.ty, call.span)?)
            }
            (argument, Some(filter), _) => {
                let value = filtered_argument(&call.form, filter);
                let ty = argument.as_ref().map(|argument| argument.ty).unwrap_or_default();
                AggArg::Column(self.row_column(lowerer, &value, ty, call.span)?)
            }
        };
        let output_name = match alias {
            Some(alias) if self.used_output_names.insert(alias.clone()) => alias.clone(),
            Some(_) | None => self.synthetic_name("__agg_"),
        };
        let AggregateCall { form, distinct, column, .. } = call;
        let ty = form.result_type(lowerer.dialect);
        let op = AggOp { func: form.func, arg, distinct };
        let expression = AggregateExpression { op, alias: output_name.clone() };
        self.aggregates.push(BoundAggregate { expression, column, form, ty });
        Ok(ColumnRef::unqualified(output_name))
    }

    /// The row column that holds `value`, added below the aggregate unless a column of the same
    /// type has it.
    fn row_column(
        &mut self,
        lowerer: &Lowerer<'_>,
        value: &ScalarExpression,
        ty: ProjectionType,
        span: Span,
    ) -> Result<ColumnRef> {
        if let ScalarExpression::Column(column) = value {
            return Ok(column.clone());
        }
        let known = |computed: &&ComputedColumn| computed.item.expr == *value && computed.ty == ty;
        if let Some(computed) = self.computed.iter().find(known) {
            return Ok(ColumnRef::unqualified(computed.item.alias.clone()));
        }
        let item = ProjectionItem { expr: value.clone(), alias: self.synthetic_name("__expr_") };
        let column = ColumnRef::unqualified(item.alias.clone());
        let rows = self.rows.as_mut().map_err(|error| error.clone())?;
        let schema = project_schema(rows, std::slice::from_ref(&item));
        rows.columns.extend(schema.map_err(|source| lowerer.ir_error(source, span))?.columns);
        self.computed.push(ComputedColumn { item, ty });
        Ok(column)
    }

    /// The aggregate over `input`, with the names that its grouping keys have in its output.
    pub(super) fn finish(
        mut self,
        lowerer: &Lowerer<'_>,
        input: RelationalExpression,
        select_span: Span,
    ) -> Result<(RelationalExpression, GroupNames)> {
        let input_columns = self.input()?;
        for column in &self.bare_columns {
            self.require_grouped(lowerer, column, input_columns)?;
        }
        let scalars = std::mem::take(&mut self.scalars);
        if !self.group_by.is_empty() {
            self.group_by.extend(scalars);
        }
        self.output_schema(lowerer, select_span)?;
        let (input, names) = if self.computed.is_empty() {
            (input, GroupNames::default())
        } else {
            let (items, names) =
                self.project_rows().map_err(|source| lowerer.ir_error(source, select_span))?;
            (RelationalExpression::Project { input: Box::new(input), items }, names)
        };
        let aggregates = self.planned();
        let plan = RelationalExpression::Aggregate {
            input: Box::new(input),
            group_by: self.group_by,
            aggregates,
        };
        Ok((plan, names))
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

    /// Projects each row to its computed columns and to the input columns the aggregate reads.
    /// The aggregate then reads the projected names, and so must every expression above it.
    fn project_rows(&mut self) -> Result<(Vec<ProjectionItem>, GroupNames), IrError> {
        let rows = self.rows.clone().unwrap_or_default();
        let keys: BTreeSet<usize> =
            self.group_by.iter().map(|key| rows.position(key)).collect::<Result<_, _>>()?;
        let arguments = self.aggregates.iter().filter_map(|agg| agg.expression.op.column());
        let reads: Vec<_> = self.group_by.iter().chain(arguments).cloned().collect();
        let mut items: Vec<_> =
            std::mem::take(&mut self.computed).into_iter().map(|computed| computed.item).collect();
        let mut names = BTreeMap::new();
        for item in &items {
            let column = ColumnRef::unqualified(item.alias.clone());
            names.insert(rows.position(&column)?, column);
        }
        for column in reads {
            let position = rows.position(&column)?;
            if names.contains_key(&position) {
                continue;
            }
            let taken = items.iter().any(|item| item.alias == column.column);
            let alias = if taken { self.synthetic_name("__expr_") } else { column.column.clone() };
            names.insert(position, ColumnRef::unqualified(alias.clone()));
            items.push(ProjectionItem { expr: ScalarExpression::Column(column), alias });
        }
        let projected = |column: &ColumnRef| {
            let position = rows.position(column).ok()?;
            Some((position, names.get(&position)?.clone()))
        };
        let arguments = self.aggregates.iter_mut().filter_map(|agg| {
            if let AggArg::Column(column) = &mut agg.expression.op.arg {
                Some(column)
            } else {
                None
            }
        });
        for column in self.group_by.iter_mut().chain(arguments) {
            if let Some((_, name)) = projected(column) {
                *column = name;
            }
        }
        names.retain(|position, _| keys.contains(position));
        Ok((items, GroupNames { rows, names }))
    }

    fn synthetic_name(&mut self, prefix: &str) -> ColumnName {
        loop {
            let candidate = ColumnName::new(format!("{prefix}{}", self.next_synthetic_id));
            self.next_synthetic_id += 1;
            let is_input = |rows: &OutputSchema| rows.columns.iter().any(|c| c.name == candidate);
            if !self.rows.as_ref().is_ok_and(is_input)
                && self.used_output_names.insert(candidate.clone())
            {
                return candidate;
            }
        }
    }
}

impl AggregateForm {
    fn result_type(&self, dialect: Dialect) -> ProjectionType {
        let argument = self.argument.as_ref().map(|argument| argument.ty).unwrap_or_default();
        let keeps_modifier =
            self.func.orders_values() && !dialect.supports(Extension::EraseExtremaModifier);
        ProjectionType {
            typmod: argument.typmod.filter(|_| keeps_modifier),
            integer: argument.integer.aggregated(self.func),
        }
    }
}

pub(super) fn counted_column<'s>(
    lowerer: &Lowerer<'_>,
    func: &Function,
    from_scope: &FromScope,
    input: &'s OutputSchema,
) -> Result<Option<&'s OutputColumn>> {
    let AggregateCall { form, column, .. } =
        lower_aggregate_call(lowerer, func, input, from_scope)?;
    let problem = if form.func != AggFunc::Count {
        Some("ratio requires COUNT")
    } else if form.filter.is_some() {
        Some("aggregate FILTER clause")
    } else if form.argument.is_some() && column.is_none() {
        Some("non-column argument to COUNT")
    } else {
        None
    };
    if let Some(problem) = problem {
        return Err(lowerer.unsupported(problem, func.span()));
    }
    let Some(column) = column else { return Ok(None) };
    let key = lowerer.plain_column(&column)?;
    input.resolve(&key).map(Some).map_err(|e| lowerer.ir_error(e, func.span()))
}

fn lower_aggregate_call(
    lowerer: &Lowerer<'_>,
    func: &Function,
    rows: &OutputSchema,
    from_scope: &FromScope,
) -> Result<AggregateCall> {
    let func_span = func.span();
    lowerer.reject_clock_function(func, func_span)?;
    let accepts_filter = lowerer.dialect.supports(Extension::RowExpressions);
    lowerer.reject_call_modifiers(func, (!accepts_filter).then_some("aggregate FILTER clause"))?;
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
    let written = single_argument(lowerer, &func.args, func_span)?;
    let argument = aggregate_argument(lowerer, agg_func, &written, rows, from_scope)?;
    let duplicates = if argument.is_none() { Duplicates::Rejected } else { duplicates };
    let distinct = match (written.treatment, duplicates) {
        (None, _)
        | (Some(DuplicateTreatment::All), Duplicates::AllOnly | Duplicates::Counted)
        | (Some(_), Duplicates::Ignored) => false,
        (Some(DuplicateTreatment::Distinct), Duplicates::Counted) => true,
        (Some(_), Duplicates::Rejected | Duplicates::AllOnly) => {
            return Err(lowerer.unsupported("aggregate DISTINCT/ALL modifier", func_span));
        }
    };
    let condition = func.filter.as_deref();
    let filter =
        condition.map(|expr| lowerer.filter_condition(expr, rows, from_scope)).transpose()?;
    let (argument, column) = argument.unzip();
    let column = column.flatten();
    if let Some(argument) = &argument
        && (column.is_none() || filter.is_some())
    {
        let ty = expression_type(rows, &argument.value);
        let ty = ty.map_err(|source| lowerer.ir_error(source, written.span))?;
        let ty = ty.unwrap_or_else(|| SqlType::Text.into());
        if agg_func.result(Some(ty), distinct).is_none() {
            let construct = if agg_func == AggFunc::Avg && ty.sql == SqlType::Numeric {
                "AVG over a numeric expression without a known scale".to_owned()
            } else {
                format!("{} over an expression of type {}", agg_func.name(), ty.sql)
            };
            return Err(lowerer.unsupported(construct, written.span));
        }
    }
    let distinct_written = written.treatment == Some(DuplicateTreatment::Distinct);
    let form = AggregateForm { func: agg_func, distinct: distinct_written, argument, filter };
    Ok(AggregateCall { form, distinct, column, span: func_span })
}

// SQL: an aggregate skips NULL arguments, so a row whose condition is not TRUE supplies NULL.
fn filtered_argument(form: &AggregateForm, filter: &RowExpression) -> ScalarExpression {
    let condition = filter.value.clone();
    let counted = match &form.argument {
        Some(argument) if form.func == AggFunc::Count && !form.distinct => {
            let present = ScalarExpression::unary(UnaryOp::IsNotNull, argument.value.clone());
            ScalarExpression::binary(BinaryOp::And, condition, present)
        }
        Some(argument) => {
            return ScalarExpression::binary(BinaryOp::When, condition, argument.value.clone());
        }
        None => condition,
    };
    ScalarExpression::binary(BinaryOp::Or, counted, ScalarExpression::Literal(Literal::Null))
}

/// The argument's value, with the reference as written if it is a column. `None` stands for `*`.
fn aggregate_argument(
    lowerer: &Lowerer<'_>,
    func: AggFunc,
    argument: &Argument<'_>,
    rows: &OutputSchema,
    from_scope: &FromScope,
) -> Result<Option<(RowExpression, Option<ColumnBinding>)>> {
    let name = func.name();
    let problem = match argument.expr {
        FunctionArgExpr::Expr(expr) => {
            let expr = unwrap_nested(expr);
            let column = lowerer.bind_column(expr, Names::Local(from_scope))?;
            if column.is_none() && !lowerer.dialect.supports(Extension::RowExpressions) {
                let nested = matches!(expr, Expr::Function(inner) if calls_aggregate(inner));
                let construct =
                    if nested { "nested aggregate inside" } else { "non-column argument to" };
                return Err(lowerer.unsupported(format!("{construct} {name}"), expr.span()));
            }
            let clause = RowClause::Argument(func);
            let value = lowerer.row_expression(expr, clause, rows, from_scope)?;
            if func.orders_values() && sql_type(rows, &value.value) == Some(SqlType::Text) {
                lowerer.require_collation("text ordering", argument.span)?;
            }
            let column =
                column.filter(|column| matches!(column.target, ScalarExpression::Column(_)));
            return Ok(Some((value, column)));
        }
        FunctionArgExpr::Wildcard if func.accepts_star() => return Ok(None),
        FunctionArgExpr::QualifiedWildcard(_) if func.accepts_star() => "qualified wildcard in",
        FunctionArgExpr::WildcardWithOptions(_) if func.accepts_star() => "wildcard modifier in",
        FunctionArgExpr::Wildcard
        | FunctionArgExpr::QualifiedWildcard(_)
        | FunctionArgExpr::WildcardWithOptions(_) => "wildcard in",
    };
    Err(lowerer.unsupported(format!("{problem} {name}"), argument.span))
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
            let span = if argument.span() == Span::empty() { func_span } else { argument.span() };
            Ok(Argument { expr, span, treatment: *duplicate_treatment })
        }
        FunctionArg::Named { .. } | FunctionArg::ExprNamed { .. } => {
            Err(lowerer.unsupported_or("named aggregate argument", argument.span(), func_span))
        }
    }
}
