use std::collections::BTreeSet;

use crate::error::{IrError, TypeContext};
use crate::expression::{AggOp, AggregateExpression, BinaryOp, Literal, ScalarExpression, UnaryOp};
use crate::names::{ColumnRef, RelationName, TableName, TableQualifier};
use crate::pattern::TextPattern;
use crate::relational::{JoinKind, ProjectionItem, RelationalExpression};
use crate::schema::{Catalog, OutputColumn, OutputSchema, SqlType};

use super::{
    claim_unique_name, lookup_table, require_summable, require_type, validate_table_columns,
};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct Typed {
    ty: Option<SqlType>,
    nullable: bool,
}

impl Typed {
    const UNTYPED_NULL: Self = Self { ty: None, nullable: true };

    const fn known(ty: SqlType, nullable: bool) -> Self {
        Self { ty: Some(ty), nullable }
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
            validate_project(&validate_plan(catalog, input)?, items)
        }
        RelationalExpression::Join { kind, left, right, on } => {
            let left_schema = validate_plan(catalog, left)?;
            let right_schema = validate_plan(catalog, right)?;
            validate_join(*kind, left_schema, right_schema, on)
        }
        RelationalExpression::Aggregate { input, group_by, aggregates } => {
            validate_aggregate(&validate_plan(catalog, input)?, group_by, aggregates)
        }
        RelationalExpression::Distinct { input } => validate_plan(catalog, input),
        RelationalExpression::Limit { input, limit } => {
            let schema = validate_plan(catalog, input)?;
            if limit.keys.is_empty() {
                return Err(IrError::EmptyOrder);
            }
            for key in &limit.keys {
                let ty = typecheck_expression(&schema, &key.expr)?.ty.unwrap_or(SqlType::Text);
                if !ty.is_orderable() && !matches!(ty, SqlType::Bool | SqlType::Text) {
                    return Err(IrError::UnorderedLimitKey(ty));
                }
            }
            Ok(schema)
        }
        RelationalExpression::Rename { input, alias } => {
            validate_rename(validate_plan(catalog, input)?, alias)
        }
    }
}

fn validate_rename(input: OutputSchema, alias: &RelationName) -> Result<OutputSchema, IrError> {
    let mut seen_names = BTreeSet::new();
    let qualifier = TableQualifier::unqualified(alias.clone());
    let columns = input
        .columns
        .into_iter()
        .map(|col| {
            claim_unique_name(&mut seen_names, &col.name)?;
            Ok(OutputColumn { qualifier: Some(qualifier.clone()), ..col })
        })
        .collect::<Result<_, IrError>>()?;
    Ok(OutputSchema::with_scopes(columns, BTreeSet::from([qualifier])))
}

fn validate_scan(
    catalog: &Catalog,
    table: &TableName,
    alias: Option<&RelationName>,
) -> Result<OutputSchema, IrError> {
    let table_schema = lookup_table(catalog, table)?;
    validate_table_columns(table_schema)?;
    let qualifier =
        alias.map_or_else(|| table.qualifier(), |name| TableQualifier::unqualified(name.clone()));
    let columns = table_schema
        .columns
        .iter()
        .map(|col| OutputColumn {
            qualifier: Some(qualifier.clone()),
            name: col.name.clone(),
            ty: col.ty,
            nullable: col.nullable,
            numeric_typmod: col.numeric_typmod,
        })
        .collect();
    Ok(OutputSchema::with_scopes(columns, BTreeSet::from([qualifier])))
}

fn validate_join(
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

fn validate_project(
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
                ty: typed.ty.unwrap_or(SqlType::Text),
                nullable: typed.nullable,
                numeric_typmod: match &item.expr {
                    ScalarExpression::Column(column) => input.resolve(column)?.numeric_typmod,
                    ScalarExpression::Literal(_)
                    | ScalarExpression::Unary { .. }
                    | ScalarExpression::Binary { .. } => None,
                },
            })
        })
        .collect::<Result<_, IrError>>()?;
    Ok(OutputSchema::with_scopes(columns, BTreeSet::new()))
}

fn validate_aggregate(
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
    let (ty, nullable) = match &agg.op {
        AggOp::CountStar => (SqlType::Int, false),
        AggOp::CountColumn(col_ref) => {
            input.resolve(col_ref)?;
            (SqlType::Int, false)
        }
        AggOp::CountDistinct(col_ref) => {
            if input.resolve(col_ref)?.ty == SqlType::Opaque {
                return Err(IrError::OpaqueDistinctCount(col_ref.clone()));
            }
            (SqlType::Int, false)
        }
        AggOp::Sum(col_ref) => {
            let ty = require_summable(input.resolve(col_ref)?.ty, TypeContext::SumArgument)?;
            // SQL SUM over zero non-NULL rows returns NULL, whereas COUNT returns 0.
            (ty, true)
        }
        AggOp::Avg(col_ref) => {
            let column = input.resolve(col_ref)?;
            require_summable(column.ty, TypeContext::AvgArgument)?;
            if column.ty == SqlType::Numeric && column.numeric_typmod.is_none() {
                return Err(IrError::UnknownAverageScale(col_ref.clone()));
            }
            (SqlType::Numeric, true)
        }
        AggOp::Min(col_ref) | AggOp::Max(col_ref) => {
            let column = input.resolve(col_ref)?;
            if !column.ty.is_orderable() && column.ty != SqlType::Text {
                return Err(IrError::UnsupportedExtremum(column.ty));
            }
            return Ok(OutputColumn {
                qualifier: None,
                name: agg.alias.clone(),
                ty: column.ty,
                nullable: true,
                numeric_typmod: column.numeric_typmod,
            });
        }
    };
    Ok(OutputColumn {
        qualifier: None,
        name: agg.alias.clone(),
        ty,
        nullable,
        numeric_typmod: None,
    })
}

fn validate_predicate(schema: &OutputSchema, expr: &ScalarExpression) -> Result<(), IrError> {
    match typecheck_expression(schema, expr)?.ty {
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

fn typecheck_expression(schema: &OutputSchema, expr: &ScalarExpression) -> Result<Typed, IrError> {
    match expr {
        ScalarExpression::Column(col_ref) => {
            let col = schema.resolve(col_ref)?;
            Ok(Typed::known(col.ty, col.nullable))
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

const fn typecheck_literal(lit: &Literal) -> Typed {
    match lit.sql_type() {
        Some(ty) => Typed::known(ty, lit.is_null()),
        None => Typed::UNTYPED_NULL,
    }
}

fn typecheck_unary(op: UnaryOp, operand: Typed) -> Result<Typed, IrError> {
    let (ty, context) = match op {
        UnaryOp::Not => (SqlType::Bool, TypeContext::NotOperand),
        UnaryOp::Neg => {
            let ty =
                if operand.ty == Some(SqlType::Numeric) { SqlType::Numeric } else { SqlType::Int };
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
    if numeric_promotion(left.ty, right.ty).is_some() {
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
        BinaryOp::Eq | BinaryOp::Neq => (left.ty, SqlType::Bool, TypeContext::EqualityComparison),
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
    if left.ty == Some(SqlType::Numeric) || right.ty == Some(SqlType::Numeric) {
        SqlType::Numeric
    } else {
        SqlType::Int
    }
}

fn ordering_operand_type(left: Typed, right: Typed) -> SqlType {
    let orderable = [left.ty, right.ty].into_iter().flatten().find(|ty| ty.is_orderable());
    orderable.unwrap_or(SqlType::Int)
}

fn require_operand_type(
    operand: Typed,
    expected: Option<SqlType>,
    context: TypeContext,
) -> Result<(), IrError> {
    match (operand.ty, expected) {
        (Some(actual), Some(expected)) => require_type(actual, expected, context),
        (None, _) | (_, None) => Ok(()),
    }
}
