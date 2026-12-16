use std::collections::BTreeSet;

use crate::aggregate::AggregateExpression;
use crate::error::{IrError, TypeContext};
use crate::expression::{BinaryOp, Literal, ScalarExpression, UnaryOp};
use crate::names::{ColumnRef, RelationName, TableName, TableQualifier};
use crate::pattern::TextPattern;
use crate::relational::{JoinKind, ProjectionItem, RelationalExpression};
use crate::schema::{Catalog, ColumnType, OutputColumn, OutputSchema, SqlType};

use super::{claim_unique_name, lookup_table, require_type, validate_table_columns};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct Typed {
    ty: Option<ColumnType>,
    nullable: bool,
}

impl Typed {
    const UNTYPED_NULL: Self = Self { ty: None, nullable: true };

    fn known(ty: impl Into<ColumnType>, nullable: bool) -> Self {
        Self { ty: Some(ty.into()), nullable }
    }

    fn sql(self) -> Option<SqlType> {
        self.ty.map(|ty| ty.sql)
    }
}

/// # Errors
/// Returns [`IrError`] if the plan fails scope, uniqueness, arity, or type validation.
pub fn validate_plan(
    catalog: &Catalog,
    plan: &RelationalExpression,
) -> Result<OutputSchema, IrError> {
    match plan {
        RelationalExpression::Scan { table, alias } => {
            validate_scan(catalog, table, alias.as_ref())
        }
        RelationalExpression::Filter { input, predicate } => {
            let input_schema = validate_plan(catalog, input)?;
            validate_predicate(&input_schema, predicate)?;
            Ok(input_schema)
        }
        RelationalExpression::Project { input, items } => {
            project_schema(&validate_plan(catalog, input)?, items)
        }
        RelationalExpression::Join { kind, left, right, on } => {
            let left_schema = validate_plan(catalog, left)?;
            let right_schema = validate_plan(catalog, right)?;
            join_schema(*kind, left_schema, right_schema, on)
        }
        RelationalExpression::Aggregate { input, group_by, aggregates } => {
            aggregate_schema(&validate_plan(catalog, input)?, group_by, aggregates)
        }
        RelationalExpression::Distinct { input } => validate_plan(catalog, input),
        RelationalExpression::Limit { input, limit } => {
            let schema = validate_plan(catalog, input)?;
            if limit.keys.is_empty() {
                return Err(IrError::EmptyOrder);
            }
            for key in &limit.keys {
                let ty = typecheck_expression(&schema, &key.expr)?.sql().unwrap_or(SqlType::Text);
                if !ty.is_orderable() && !matches!(ty, SqlType::Bool | SqlType::Text) {
                    return Err(IrError::UnorderedLimitKey(ty));
                }
            }
            Ok(schema)
        }
        RelationalExpression::Rename { input, alias } => {
            rename_schema(validate_plan(catalog, input)?, alias)
        }
    }
}

/// The schema of a subquery renamed to `alias`.
///
/// # Errors
/// Returns [`IrError::DuplicateColumnName`] when two input columns share a name.
pub fn rename_schema(input: OutputSchema, alias: &RelationName) -> Result<OutputSchema, IrError> {
    let mut seen_names = BTreeSet::new();
    for col in &input.columns {
        claim_unique_name(&mut seen_names, &col.name)?;
    }
    Ok(input.requalified(TableQualifier::unqualified(alias.clone())))
}

fn validate_scan(
    catalog: &Catalog,
    table: &TableName,
    alias: Option<&RelationName>,
) -> Result<OutputSchema, IrError> {
    let table_schema = lookup_table(catalog, table)?;
    validate_table_columns(table_schema)?;
    Ok(OutputSchema::of_table(table, table_schema).requalified(scan_qualifier(table, alias)))
}

/// The name a scan of `table` is visible by: its alias, or else the table name.
#[must_use]
pub fn scan_qualifier(table: &TableName, alias: Option<&RelationName>) -> TableQualifier {
    alias.map_or_else(|| table.qualifier(), |name| TableQualifier::unqualified(name.clone()))
}

/// The schema of a join, after checking its `ON` predicate.
///
/// # Errors
/// Returns [`IrError`] when both sides expose the same scope or `on` fails type checking.
pub fn join_schema(
    kind: JoinKind,
    left: OutputSchema,
    right: OutputSchema,
    on: &ScalarExpression,
) -> Result<OutputSchema, IrError> {
    let left_qualifiers = left.visible_scopes();
    let right_qualifiers = right.visible_scopes();
    if let Some(conflict) = right_qualifiers
        .iter()
        .find(|right_q| left_qualifiers.iter().any(|left_q| left_q.conflicts_with(right_q)))
    {
        return Err(IrError::DuplicateTableScope(conflict.clone()));
    }
    // LEFT JOIN emits NULL-padded right columns when no right row satisfies the ON predicate.
    let left_output = match kind {
        JoinKind::Semi | JoinKind::Anti => Some(left.clone()),
        JoinKind::Inner | JoinKind::Left => None,
    };
    let right_null_padded = kind == JoinKind::Left;
    let right_columns = right
        .columns
        .into_iter()
        .map(|col| OutputColumn { nullable: col.nullable || right_null_padded, ..col });
    let mut scopes = left_qualifiers;
    scopes.extend(right_qualifiers);
    let combined =
        OutputSchema::with_scopes(left.columns.into_iter().chain(right_columns).collect(), scopes);
    validate_predicate(&combined, on)?;
    Ok(left_output.unwrap_or(combined))
}

/// The schema of a projection of `items` over `input`.
///
/// # Errors
/// Returns [`IrError`] when the projection is empty, repeats an alias or fails type checking.
pub fn project_schema(
    input: &OutputSchema,
    items: &[ProjectionItem],
) -> Result<OutputSchema, IrError> {
    if items.is_empty() {
        return Err(IrError::EmptyProjection);
    }
    let mut seen_aliases = BTreeSet::new();
    let columns = items
        .iter()
        .map(|item| {
            claim_unique_name(&mut seen_aliases, &item.alias)?;
            let typed = typecheck_expression(input, &item.expr)?;
            Ok(OutputColumn {
                qualifier: None,
                name: item.alias.clone(),
                // Bare untyped NULL in a projection defaults to nullable TEXT.
                ty: typed.ty.unwrap_or_else(|| SqlType::Text.into()),
                nullable: typed.nullable,
            })
        })
        .collect::<Result<_, IrError>>()?;
    Ok(OutputSchema::with_scopes(columns, BTreeSet::new()))
}

/// The schema of a grouped or global aggregate over `input`.
///
/// # Errors
/// Returns [`IrError`] when keys or aggregates fail to resolve or an aggregate rejects its argument.
pub fn aggregate_schema(
    input: &OutputSchema,
    group_by: &[ColumnRef],
    aggregates: &[AggregateExpression],
) -> Result<OutputSchema, IrError> {
    if group_by.is_empty() && aggregates.is_empty() {
        return Err(IrError::EmptyAggregate);
    }
    let mut seen_group_keys = BTreeSet::new();
    let mut seen_bare_names = BTreeSet::new();
    let mut columns = Vec::with_capacity(group_by.len() + aggregates.len());

    for col_ref in group_by {
        let column = input.resolve(col_ref)?;
        if !seen_group_keys.insert((column.qualifier.clone(), column.name.clone())) {
            return Err(IrError::DuplicateColumnName(column.name.clone()));
        }
        seen_bare_names.insert(column.name.clone());
        columns.push(column.clone());
    }

    for agg in aggregates {
        let column = aggregate_column(input, agg)?;
        claim_unique_name(&mut seen_bare_names, &column.name)?;
        columns.push(column);
    }

    Ok(OutputSchema::with_scopes(columns, input.visible_scopes()))
}

fn aggregate_column(
    input: &OutputSchema,
    agg: &AggregateExpression,
) -> Result<OutputColumn, IrError> {
    let argument = agg.op.column().map(|column| input.resolve(column)).transpose()?;
    let result =
        agg.op.func.result(argument.map(|column| column.ty), agg.op.distinct).ok_or_else(|| {
            IrError::UnsupportedAggregateArgument {
                op: agg.op.clone(),
                ty: argument.map(|column| column.ty.sql),
            }
        })?;
    Ok(OutputColumn {
        qualifier: None,
        name: agg.alias.clone(),
        ty: result.ty,
        nullable: result.nullable,
    })
}

fn validate_predicate(schema: &OutputSchema, expr: &ScalarExpression) -> Result<(), IrError> {
    match typecheck_expression(schema, expr)?.sql() {
        Some(SqlType::Bool) | None => Ok(()),
        Some(
            actual @ (SqlType::Int
            | SqlType::Text
            | SqlType::Date
            | SqlType::Timestamp
            | SqlType::TimestampTz
            | SqlType::Numeric
            | SqlType::Opaque),
        ) => Err(IrError::PredicateNotBool { actual }),
    }
}

/// The type of `expr` over `schema`, or `None` for an untyped `NULL`.
///
/// # Errors
/// Returns [`IrError`] when a column does not resolve or an operand has the wrong type.
pub fn expression_type(
    schema: &OutputSchema,
    expr: &ScalarExpression,
) -> Result<Option<ColumnType>, IrError> {
    typecheck_expression(schema, expr).map(|typed| typed.ty)
}

fn typecheck_expression(schema: &OutputSchema, expr: &ScalarExpression) -> Result<Typed, IrError> {
    match expr {
        ScalarExpression::Column(col_ref) => {
            let col = schema.resolve(col_ref)?;
            Ok(Typed { ty: Some(col.ty), nullable: col.nullable })
        }
        ScalarExpression::Literal(lit) => Ok(typecheck_literal(lit)),
        ScalarExpression::Unary { op, expr } => {
            typecheck_unary(*op, typecheck_expression(schema, expr)?)
        }
        ScalarExpression::Binary { op, left, right } => {
            if let Some(case) = op.pattern_case() {
                let ScalarExpression::Literal(Literal::Text(source)) = right.as_ref() else {
                    return Err(IrError::InvalidTextPattern);
                };
                TextPattern::parse(case, source).ok_or(IrError::InvalidTextPattern)?;
            }
            let left_typed = typecheck_expression(schema, left)?;
            let right_typed = typecheck_expression(schema, right)?;
            typecheck_binary(*op, left_typed, right_typed)
        }
    }
}

fn typecheck_literal(lit: &Literal) -> Typed {
    match lit.sql_type() {
        Some(ty) => Typed::known(ty, lit.is_null()),
        None => Typed::UNTYPED_NULL,
    }
}

fn typecheck_unary(op: UnaryOp, operand: Typed) -> Result<Typed, IrError> {
    let (ty, context) = match op {
        UnaryOp::Not => (SqlType::Bool, TypeContext::NotOperand),
        UnaryOp::Neg => {
            let ty = if operand.sql() == Some(SqlType::Numeric) {
                SqlType::Numeric
            } else {
                SqlType::Int
            };
            (ty, TypeContext::UnaryNegationOperand)
        }
        // SQL IS NULL and IS NOT NULL always evaluate to TRUE or FALSE, never NULL.
        UnaryOp::IsNull | UnaryOp::IsNotNull => return Ok(Typed::known(SqlType::Bool, false)),
    };
    require_operand_type(operand, Some(ty), context)?;
    Ok(Typed::known(ty, operand.nullable))
}

fn typecheck_binary(op: BinaryOp, left: Typed, right: Typed) -> Result<Typed, IrError> {
    let nullable = left.nullable || right.nullable;
    if numeric_promotion(left.sql(), right.sql()).is_some() {
        match op {
            BinaryOp::Eq
            | BinaryOp::Neq
            | BinaryOp::Lt
            | BinaryOp::Lte
            | BinaryOp::Gt
            | BinaryOp::Gte => return Ok(Typed::known(SqlType::Bool, nullable)),
            BinaryOp::Add | BinaryOp::Sub => return Ok(Typed::known(SqlType::Numeric, nullable)),
            BinaryOp::And
            | BinaryOp::Or
            | BinaryOp::TextBefore
            | BinaryOp::Like
            | BinaryOp::ILike => {}
        }
    }
    let (operand_ty, result_ty, context) = match op {
        BinaryOp::Eq | BinaryOp::Neq => {
            (left.sql(), SqlType::Bool, TypeContext::EqualityComparison)
        }
        BinaryOp::Like | BinaryOp::ILike => {
            (Some(SqlType::Text), SqlType::Bool, TypeContext::TextPattern)
        }
        BinaryOp::TextBefore => {
            (Some(SqlType::Text), SqlType::Bool, TypeContext::OrderingComparison)
        }
        BinaryOp::Lt | BinaryOp::Lte | BinaryOp::Gt | BinaryOp::Gte => (
            Some(ordering_operand_type(left, right)),
            SqlType::Bool,
            TypeContext::OrderingComparison,
        ),
        BinaryOp::Add | BinaryOp::Sub => {
            let ty = arithmetic_operand_type(left, right);
            (Some(ty), ty, TypeContext::ArithmeticOperand)
        }
        BinaryOp::And | BinaryOp::Or => {
            (Some(SqlType::Bool), SqlType::Bool, TypeContext::LogicalOperand)
        }
    };
    require_operand_type(left, operand_ty, context)?;
    require_operand_type(right, operand_ty, context)?;
    // SQL 3-valued logic: a NULL operand can make the result NULL, so nullability propagates.
    Ok(Typed::known(result_ty, nullable))
}

const fn is_numeric_compatible(ty: Option<SqlType>) -> bool {
    match ty {
        None | Some(SqlType::Int | SqlType::Numeric) => true,
        Some(
            SqlType::Bool
            | SqlType::Text
            | SqlType::Date
            | SqlType::Timestamp
            | SqlType::TimestampTz
            | SqlType::Opaque,
        ) => false,
    }
}

fn numeric_promotion(left: Option<SqlType>, right: Option<SqlType>) -> Option<SqlType> {
    let has_numeric = left == Some(SqlType::Numeric) || right == Some(SqlType::Numeric);
    if has_numeric && is_numeric_compatible(left) && is_numeric_compatible(right) {
        Some(SqlType::Numeric)
    } else {
        None
    }
}

fn arithmetic_operand_type(left: Typed, right: Typed) -> SqlType {
    if left.sql() == Some(SqlType::Numeric) || right.sql() == Some(SqlType::Numeric) {
        SqlType::Numeric
    } else {
        SqlType::Int
    }
}

fn ordering_operand_type(left: Typed, right: Typed) -> SqlType {
    let orderable = [left.sql(), right.sql()].into_iter().flatten().find(|ty| ty.is_orderable());
    orderable.unwrap_or(SqlType::Int)
}

fn require_operand_type(
    operand: Typed,
    expected: Option<SqlType>,
    context: TypeContext,
) -> Result<(), IrError> {
    match (operand.sql(), expected) {
        (Some(actual), Some(expected)) => require_type(actual, expected, context),
        (None, _) | (_, None) => Ok(()),
    }
}
