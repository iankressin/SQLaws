use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use crate::aggregate::{AggResult, AggregateExpression};
use crate::claim::{Claim, Piece, Probe};
use crate::error::{IrError, TypeContext};
use crate::expression::{BinaryOp, CaseBranch, Literal, Parameter, ScalarExpression, UnaryOp};
use crate::law::VerificationSpec;
use crate::names::{ColumnName, ColumnRef, RelationName, TableName, TableQualifier};
use crate::pattern::TextPattern;
use crate::relational::{JoinKind, ProjectionItem, RelationalExpression};
use crate::schema::{Catalog, ColumnType, OutputColumn, OutputSchema, SqlType, TableSchema};
use crate::time_op::TimeOp;

/// # Errors
/// Returns [`IrError`] if any catalog table defines duplicate column names.
pub fn validate_catalog(catalog: &Catalog) -> Result<(), IrError> {
    catalog.tables.values().try_for_each(validate_table_columns)
}

/// # Errors
/// Returns [`IrError`] if any catalog table is invalid, or if any axiom claim and then any law
/// claim fails [`validate_claim`]. The first error wins.
pub fn validate_spec(spec: &VerificationSpec) -> Result<(), IrError> {
    validate_assumptions(spec)?;
    spec.laws.iter().try_for_each(|claim| validate_claim(&spec.catalog, claim))
}

/// # Errors
/// Returns [`IrError`] for an invalid catalog, conditional axiom or invalid axiom probe.
pub fn validate_assumptions(spec: &VerificationSpec) -> Result<(), IrError> {
    validate_catalog(&spec.catalog)?;
    for axiom in &spec.axioms {
        if axiom.prerequisite.is_some() {
            return Err(IrError::ConditionalAxiom { claim: axiom.label.text.clone() });
        }
        validate_claim(&spec.catalog, axiom)?;
    }
    Ok(())
}

#[doc = "Collects the shared parameter domain of a statement and its probes.\n\n# Errors\nRejects two declarations of one position with different types or nullability."]
pub fn collect_parameters<'a>(
    plans: impl IntoIterator<Item = &'a RelationalExpression>,
) -> Result<BTreeMap<NonZeroUsize, Parameter>, IrError> {
    let mut parameters = BTreeMap::new();
    for node in plans.into_iter().flat_map(RelationalExpression::scalar_nodes) {
        let ScalarExpression::Parameter(parameter) = node else { continue };
        if parameters.insert(parameter.position, *parameter).is_some_and(|old| old != *parameter) {
            return Err(IrError::ConflictingParameter(parameter.position));
        }
    }
    Ok(parameters)
}

/// # Errors
/// Returns [`IrError::ClaimWithoutProbes`] if `claim` has no probes, the error of
/// [`validate_plan`] for the first probe whose rows fail validation, or [`IrError::UnknownColumn`]
/// or [`IrError::AmbiguousColumn`] for the first message piece that names no single column the
/// probe returns.
pub fn validate_claim(catalog: &Catalog, claim: &Claim) -> Result<(), IrError> {
    if claim.probes.is_empty() || claim.prerequisite.as_ref().is_some_and(|p| p.probes.is_empty()) {
        return Err(IrError::ClaimWithoutProbes { claim: claim.label.text.clone() });
    }
    claim.all_probes().try_for_each(|probe| validate_probe(catalog, probe))
}

fn validate_probe(catalog: &Catalog, probe: &Probe) -> Result<(), IrError> {
    let schema = validate_plan(catalog, &probe.rows)?;
    probe.says.0.iter().try_for_each(|piece| match piece {
        Piece::Text(_) => Ok(()),
        Piece::Value(column) | Piece::Count(column) => {
            schema.resolve_unqualified(column).map(|_| ())
        }
    })
}

fn claim_unique_name(seen: &mut BTreeSet<ColumnName>, name: &ColumnName) -> Result<(), IrError> {
    if seen.insert(name.clone()) {
        return Ok(());
    }
    Err(IrError::DuplicateColumnName(name.clone()))
}

fn validate_table_columns(table: &TableSchema) -> Result<(), IrError> {
    let mut seen = BTreeSet::new();
    table.columns.iter().try_for_each(|col| {
        claim_unique_name(&mut seen, &col.name)?;
        if col.ty.typmod.is_some() && col.ty.sql != SqlType::Numeric {
            return Err(IrError::TypmodOnNonNumericColumn {
                column: col.name.clone(),
                ty: col.ty.sql,
            });
        }
        Ok(())
    })
}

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
    use RelationalExpression::{
        Aggregate, Distinct, Filter, Join, Limit, Project, Rename, Scan, UnionAll,
    };
    match plan {
        Scan { table, alias } => {
            let table_schema =
                catalog.table(table).ok_or_else(|| IrError::UnknownTable(table.qualifier()))?;
            validate_table_columns(table_schema)?;
            let qualifier = scan_qualifier(table, alias.as_ref());
            Ok(OutputSchema::of_table(table, table_schema).requalified(qualifier))
        }
        Filter { input, predicate } => {
            let input_schema = validate_plan(catalog, input)?;
            validate_predicate(&input_schema, predicate)?;
            Ok(input_schema)
        }
        Project { input, items } => project_schema(&validate_plan(catalog, input)?, items),
        Join { kind, left, right, on } => {
            let left_schema = validate_plan(catalog, left)?;
            let right_schema = validate_plan(catalog, right)?;
            join_schema(*kind, left_schema, right_schema, on)
        }
        UnionAll { left, right } => {
            union_all_schema(&validate_plan(catalog, left)?, &validate_plan(catalog, right)?)
        }
        Aggregate { input, group_by, aggregates } => {
            aggregate_schema(&validate_plan(catalog, input)?, group_by, aggregates)
        }
        Distinct { input } => validate_plan(catalog, input),
        Limit { input, limit } => {
            let schema = validate_plan(catalog, input)?;
            if limit.partition.is_empty() && limit.keys.is_empty() {
                return Err(IrError::EmptyOrder);
            }
            for expr in &limit.partition {
                typecheck_expression(&schema, expr)?;
            }
            for key in &limit.keys {
                let ty = typecheck_expression(&schema, &key.expr)?.sql().unwrap_or(SqlType::Text);
                if !ty.is_orderable() && !matches!(ty, SqlType::Bool | SqlType::Text) {
                    return Err(IrError::UnorderedLimitKey(ty));
                }
            }
            Ok(schema)
        }
        Rename { input, alias } => rename_schema(validate_plan(catalog, input)?, alias),
    }
}

/// The schema of a subquery renamed to `alias`.
///
/// # Errors
/// Returns [`IrError::DuplicateColumnName`] when two input columns share a name.
pub fn rename_schema(input: OutputSchema, alias: &RelationName) -> Result<OutputSchema, IrError> {
    let mut seen_names = BTreeSet::new();
    input.columns.iter().try_for_each(|col| claim_unique_name(&mut seen_names, &col.name))?;
    Ok(input.requalified(TableQualifier::unqualified(alias.clone())))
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
    let left_output = match kind {
        JoinKind::Semi | JoinKind::Anti => Some(left.clone()),
        JoinKind::Inner | JoinKind::Left | JoinKind::Full => None,
    };
    // SQL: LEFT JOIN emits NULL-padded right columns when no right row satisfies the ON predicate.
    // SQL: FULL JOIN also emits NULL-padded left columns for each unmatched right row.
    let pad_left = kind == JoinKind::Full;
    let pad_right = matches!(kind, JoinKind::Left | JoinKind::Full);
    let pad = |col: OutputColumn, padded| OutputColumn { nullable: col.nullable || padded, ..col };
    let left_columns = left.columns.into_iter().map(|col| pad(col, pad_left));
    let right_columns = right.columns.into_iter().map(|col| pad(col, pad_right));
    let scopes = left_qualifiers.into_iter().chain(right_qualifiers).collect();
    let combined = OutputSchema::with_scopes(left_columns.chain(right_columns).collect(), scopes);
    validate_predicate(&combined, on)?;
    Ok(left_output.unwrap_or(combined))
}

/// The columns `UNION ALL` returns: the left names, each column nullable if either side is.
///
/// # Errors
/// Returns [`IrError::UnionWidthMismatch`] if the inputs have different column counts,
/// [`IrError::DuplicateColumnName`] if two left columns share a name, or
/// [`IrError::TypeMismatch`] for the first pair of columns whose SQL types differ.
pub fn union_all_schema(
    left: &OutputSchema,
    right: &OutputSchema,
) -> Result<OutputSchema, IrError> {
    let (left_width, right_width) = (left.columns.len(), right.columns.len());
    if left_width != right_width {
        return Err(IrError::UnionWidthMismatch { left: left_width, right: right_width });
    }
    let mut seen_names = BTreeSet::new();
    let columns = left
        .columns
        .iter()
        .zip(&right.columns)
        .map(|(first, second)| {
            claim_unique_name(&mut seen_names, &first.name)?;
            let (expected, actual) = (first.ty.sql, second.ty.sql);
            if expected != actual {
                let context = TypeContext::UnionColumn;
                return Err(IrError::TypeMismatch { expected, actual, context });
            }
            // PostgreSQL: a result column keeps a precision and scale only if both inputs share it.
            let ty = ColumnType {
                sql: expected,
                typmod: first.ty.typmod.filter(|typmod| Some(*typmod) == second.ty.typmod),
                collation: first.ty.collation.filter(|name| Some(*name) == second.ty.collation),
            };
            let nullable = first.nullable || second.nullable;
            Ok(OutputColumn { qualifier: None, name: first.name.clone(), ty, nullable })
        })
        .collect::<Result<_, IrError>>()?;
    Ok(OutputSchema::with_scopes(columns, BTreeSet::new()))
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
                // PostgreSQL: bare untyped NULL in a projection defaults to nullable TEXT.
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
    let argument_type = argument.map(|column| column.ty);
    let Some(AggResult { ty, nullable }) = agg.op.func.result(argument_type, agg.op.distinct)
    else {
        let ty = argument_type.map(|ty| ty.sql);
        return Err(IrError::UnsupportedAggregateArgument { op: agg.op.clone(), ty });
    };
    Ok(OutputColumn { qualifier: None, name: agg.alias.clone(), ty, nullable })
}

/// # Errors
/// Returns [`IrError`] unless the WHERE or ON expression resolves to a Boolean or untyped NULL.
pub fn validate_predicate(schema: &OutputSchema, expr: &ScalarExpression) -> Result<(), IrError> {
    let not_bool = typecheck_expression(schema, expr)?.sql().filter(|ty| *ty != SqlType::Bool);
    not_bool.map_or(Ok(()), |actual| Err(IrError::PredicateNotBool { actual }))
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
        ScalarExpression::Parameter(parameter) => {
            if parameter.ty == SqlType::Opaque {
                return Err(IrError::OpaqueParameter(parameter.position));
            }
            Ok(Typed::known(parameter.ty, parameter.nullable))
        }
        ScalarExpression::Column(col_ref) => {
            let col = schema.resolve(col_ref)?;
            Ok(Typed::known(col.ty, col.nullable))
        }
        ScalarExpression::Literal(lit) => {
            Ok(lit.sql_type().map_or(Typed::UNTYPED_NULL, |ty| Typed::known(ty, lit.is_null())))
        }
        ScalarExpression::Unary { op, expr } => {
            typecheck_unary(op, typecheck_expression(schema, expr)?)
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
        ScalarExpression::Case { branches, otherwise } => {
            typecheck_case(schema, branches, otherwise)
        }
    }
}

fn typecheck_case(
    schema: &OutputSchema,
    branches: &[CaseBranch],
    otherwise: &ScalarExpression,
) -> Result<Typed, IrError> {
    if branches.is_empty() {
        return Err(IrError::EmptyCase);
    }
    for CaseBranch { condition, .. } in branches {
        let condition = typecheck_expression(schema, condition)?;
        require_operand_type(condition, Some(SqlType::Bool), TypeContext::CaseCondition)?;
    }
    let values = branches
        .iter()
        .map(|branch| &branch.value)
        .chain([otherwise])
        .map(|value| typecheck_expression(schema, value))
        .collect::<Result<Vec<_>, _>>()?;
    let mut ty = values.iter().find_map(|value| value.ty).unwrap_or_else(|| SqlType::Text.into());
    for value in &values {
        require_operand_type(*value, Some(ty.sql), TypeContext::CaseResult)?;
    }
    // PostgreSQL: results share a modifier only if every typed result has it. `NULL::NUMERIC` has
    // none; an untyped NULL stores no value, so it leaves the modifier alone.
    if values.iter().filter_map(|value| value.ty).any(|other| other.typmod != ty.typmod) {
        ty.typmod = None;
    }
    Ok(Typed::known(ty, values.iter().any(|value| value.nullable)))
}

fn typecheck_unary(op: &UnaryOp, operand: Typed) -> Result<Typed, IrError> {
    let (operand_ty, result_ty, context) = match op {
        UnaryOp::Not => (SqlType::Bool, SqlType::Bool.into(), TypeContext::NotOperand),
        UnaryOp::Neg => {
            let ty = arithmetic_operand_type(&[operand.sql()]);
            (ty, ty.into(), TypeContext::UnaryNegationOperand)
        }
        UnaryOp::CastToInt => {
            (SqlType::Numeric, SqlType::Int.into(), TypeContext::ArithmeticOperand)
        }
        UnaryOp::CastToNumeric(typmod) => {
            let ty = ColumnType::numeric(Some(*typmod));
            (SqlType::Numeric, ty, TypeContext::ArithmeticOperand)
        }
        // SQL: IS NULL and IS NOT NULL always evaluate to TRUE or FALSE, never NULL.
        UnaryOp::IsNull | UnaryOp::IsNotNull => return Ok(Typed::known(SqlType::Bool, false)),
        UnaryOp::Time(op) => return typecheck_time_op(op, operand),
    };
    require_operand_type(operand, Some(operand_ty), context)?;
    // SQL: a unary operator or cast of NULL is NULL, so nullability propagates.
    Ok(Typed::known(result_ty, operand.nullable))
}

// PostgreSQL: EXTRACT is NULL for an infinite value, except for the fields that grow without
// bound.
fn typecheck_time_op(op: &TimeOp, operand: Typed) -> Result<Typed, IrError> {
    let ty = operand.sql().unwrap_or(SqlType::Timestamp);
    let is_accepted = match ty {
        SqlType::Timestamp | SqlType::TimestampTz => true,
        SqlType::Date => !matches!(op, TimeOp::Map(_)),
        SqlType::Int | SqlType::Bool | SqlType::Text | SqlType::Numeric | SqlType::Opaque => false,
    };
    if !is_accepted {
        let (expected, context) = (SqlType::Timestamp, TypeContext::TimeOperand);
        return Err(IrError::TypeMismatch { expected, actual: ty, context });
    }
    let nullable = match op {
        TimeOp::Extract(field) => operand.nullable || !field.grows_without_bound(),
        TimeOp::ToDate | TimeOp::ToTimestamp | TimeOp::ToTimestampTz | TimeOp::Map(_) => {
            operand.nullable
        }
    };
    Ok(Typed::known(op.result_type(ty), nullable))
}

fn typecheck_binary(op: BinaryOp, left: Typed, right: Typed) -> Result<Typed, IrError> {
    let nullable = left.nullable || right.nullable;
    let promoted = promotes_to_numeric(left.sql(), right.sql());
    let (operand_ty, result_ty, context) = match op {
        BinaryOp::Coalesce => return typecheck_coalesce(left, right),
        BinaryOp::When => return typecheck_when(left, right),
        BinaryOp::Eq
        | BinaryOp::Neq
        | BinaryOp::Lt
        | BinaryOp::Lte
        | BinaryOp::Gt
        | BinaryOp::Gte
            if promoted =>
        {
            return Ok(Typed::known(SqlType::Bool, nullable));
        }
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul if promoted => {
            return Ok(Typed::known(SqlType::Numeric, nullable));
        }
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
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
            let ty = arithmetic_operand_type(&[left.sql(), right.sql()]);
            (Some(ty), ty, TypeContext::ArithmeticOperand)
        }
        BinaryOp::And | BinaryOp::Or => {
            (Some(SqlType::Bool), SqlType::Bool, TypeContext::LogicalOperand)
        }
    };
    require_operand_type(left, operand_ty, context)?;
    require_operand_type(right, operand_ty, context)?;
    // SQL: 3-valued logic: a NULL operand can make the result NULL, so nullability propagates.
    Ok(Typed::known(result_ty, nullable))
}

fn typecheck_coalesce(left: Typed, right: Typed) -> Result<Typed, IrError> {
    require_operand_type(right, left.sql(), TypeContext::EqualityComparison)?;
    let mut ty = left.ty.or(right.ty).unwrap_or_else(|| SqlType::Text.into());
    if left.ty != right.ty {
        ty.typmod = None;
    }
    Ok(Typed::known(ty, left.nullable && right.nullable))
}

// PostgreSQL: implicitly casts an int operand to numeric when the other operand is numeric.
fn promotes_to_numeric(left: Option<SqlType>, right: Option<SqlType>) -> bool {
    let operands = [left, right];
    operands.contains(&Some(SqlType::Numeric))
        && operands.into_iter().all(|ty| ty.is_none_or(SqlType::is_numeric))
}

fn arithmetic_operand_type(operands: &[Option<SqlType>]) -> SqlType {
    if operands.contains(&Some(SqlType::Numeric)) { SqlType::Numeric } else { SqlType::Int }
}

fn ordering_operand_type(left: Typed, right: Typed) -> SqlType {
    let orderable = [left.sql(), right.sql()].into_iter().flatten().find(|ty| ty.is_orderable());
    orderable.unwrap_or(SqlType::Int)
}

// SQL: CASE without ELSE is NULL where its condition is FALSE or UNKNOWN.
fn typecheck_when(condition: Typed, value: Typed) -> Result<Typed, IrError> {
    require_operand_type(condition, Some(SqlType::Bool), TypeContext::LogicalOperand)?;
    Ok(Typed::known(value.ty.unwrap_or_else(|| SqlType::Text.into()), true))
}

fn require_operand_type(
    operand: Typed,
    expected: Option<SqlType>,
    context: TypeContext,
) -> Result<(), IrError> {
    match (operand.sql(), expected) {
        (Some(actual), Some(expected)) if actual != expected => {
            Err(IrError::TypeMismatch { expected, actual, context })
        }
        (Some(_), Some(_)) | (None, _) | (_, None) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Typed, typecheck_binary};
    use crate::{BinaryOp, ColumnType, IrError, NumericTypmod, SqlType, TypeContext};

    #[test]
    fn coalesce_needs_a_common_type_and_is_nullable_only_if_both_inputs_are() {
        let null = Typed::UNTYPED_NULL;
        let flag = Typed::known(SqlType::Bool, true);
        let required = Typed::known(SqlType::Bool, false);
        for (left, right, expected) in [
            (null, null, Typed::known(SqlType::Text, true)),
            (null, flag, flag),
            (flag, null, flag),
            (flag, required, required),
            (required, flag, required),
        ] {
            assert_eq!(typecheck_binary(BinaryOp::Coalesce, left, right), Ok(expected));
        }
        let int = Typed::known(SqlType::Int, false);
        for ty in [SqlType::Numeric, SqlType::Text, SqlType::Bool] {
            assert!(matches!(
                typecheck_binary(BinaryOp::Coalesce, Typed::known(ty, true), int),
                Err(IrError::TypeMismatch { .. })
            ));
        }
    }

    #[test]
    fn a_conditional_value_is_nullable_and_keeps_its_type() {
        let typmod = NumericTypmod::new(12, 2).unwrap();
        let condition = Typed::known(SqlType::Bool, false);
        for ty in [SqlType::Int.into(), SqlType::Opaque.into(), ColumnType::numeric(Some(typmod))] {
            for condition in [condition, Typed::UNTYPED_NULL] {
                let result = typecheck_binary(BinaryOp::When, condition, Typed::known(ty, false));
                assert_eq!(result, Ok(Typed::known(ty, true)));
            }
        }
        let untyped = typecheck_binary(BinaryOp::When, condition, Typed::UNTYPED_NULL);
        assert_eq!(untyped, Ok(Typed::known(SqlType::Text, true)));
        let int = Typed::known(SqlType::Int, false);
        assert!(matches!(
            typecheck_binary(BinaryOp::When, int, int),
            Err(IrError::TypeMismatch { context: TypeContext::LogicalOperand, .. })
        ));
    }

    #[test]
    fn coalesce_preserves_only_a_shared_numeric_typmod() {
        let fixed = |scale| {
            let typmod = NumericTypmod::new(12, scale).unwrap();
            Typed::known(ColumnType::numeric(Some(typmod)), true)
        };
        let amount = fixed(2);
        let numeric = Typed::known(SqlType::Numeric, false);
        let coalesce = |right| typecheck_binary(BinaryOp::Coalesce, amount, right);
        assert_eq!(coalesce(amount), Ok(amount));
        assert_eq!(coalesce(fixed(3)), Ok(Typed::known(SqlType::Numeric, true)));
        assert_eq!(coalesce(numeric), Ok(numeric));
    }
}
