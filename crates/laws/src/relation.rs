use sqlws_ir::{
    AggOp, AggregateExpression, BinaryOp, CaseBranch, Catalog, CellValue, ColumnName, ColumnRef,
    IrError, JoinKind, Literal, OutputColumn, OutputSchema, ProjectionItem, RelationName,
    RelationalExpression, Row, ScalarExpression, SqlType, TableName, aggregate_schema, join_schema,
    project_schema, rename_schema, validate_plan, validate_predicate,
};

use crate::shared::eval::evaluate;
use crate::shared::logic::TwoValued;

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum ProjectedNumber {
    Constant(ScalarExpression),
    ParameterDependent,
    NullOrRow,
    PerRow,
}

/// Whether `PostgreSQL` still has the value behind a condition in the query after it folds
/// constants, before it reads a row.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum Planned {
    Kept,
    Removed,
    Unclear,
}

impl Planned {
    fn behind(self, reachable: Self) -> Self {
        if self == Self::Kept { reachable } else { self }
    }
}

#[derive(Debug, Clone)]
pub struct Relation<'c> {
    catalog: &'c Catalog,
    plan: RelationalExpression,
    columns: OutputSchema,
    table: Option<TableName>,
}

impl<'c> Relation<'c> {
    /// # Errors
    /// Returns [`IrError::UnknownTable`] when the catalog lacks `table`.
    pub fn from_table(catalog: &'c Catalog, table: &TableName) -> Result<Self, IrError> {
        let plan = RelationalExpression::Scan { table: table.clone(), alias: None };
        let columns = validate_plan(catalog, &plan)?;
        Ok(Self { catalog, plan, columns, table: Some(table.clone()) })
    }

    /// # Errors
    /// Returns [`IrError`] when `plan` fails validation.
    pub fn from_plan(catalog: &'c Catalog, plan: RelationalExpression) -> Result<Self, IrError> {
        let columns = validate_plan(catalog, &plan)?;
        Ok(Self { catalog, plan, columns, table: None })
    }

    #[must_use]
    pub(crate) const fn catalog(&self) -> &'c Catalog {
        self.catalog
    }

    #[must_use]
    pub const fn plan(&self) -> &RelationalExpression {
        &self.plan
    }

    #[must_use]
    pub const fn columns(&self) -> &OutputSchema {
        &self.columns
    }

    #[must_use]
    pub(crate) fn column_names(&self) -> Vec<ColumnName> {
        self.columns.columns.iter().map(|column| column.name.clone()).collect()
    }

    #[must_use]
    pub const fn table(&self) -> Option<&TableName> {
        self.table.as_ref()
    }

    #[must_use]
    pub fn into_plan(self) -> RelationalExpression {
        self.plan
    }

    /// # Errors
    /// Returns [`IrError::UnknownColumn`] or [`IrError::AmbiguousColumn`].
    pub fn col(&self, name: &ColumnName) -> Result<ScalarExpression, IrError> {
        Ok(ScalarExpression::Column(self.col_ref(name)?))
    }

    /// # Errors
    /// Returns [`IrError::UnknownColumn`] or [`IrError::AmbiguousColumn`].
    pub fn col_ref(&self, name: &ColumnName) -> Result<ColumnRef, IrError> {
        let column = self.output_column(name)?;
        Ok(ColumnRef { table: column.qualifier.clone(), column: column.name.clone() })
    }

    /// # Errors
    /// Returns [`IrError::UnknownColumn`] or [`IrError::AmbiguousColumn`].
    pub fn column_type(&self, name: &ColumnName) -> Result<SqlType, IrError> {
        Ok(self.output_column(name)?.ty.sql)
    }

    #[must_use]
    pub fn fresh_name(&self, wanted: &str) -> ColumnName {
        let mut name = ColumnName::new(wanted);
        let mut suffix: u64 = 0;
        while self.columns.columns.iter().any(|column| column.name == name) {
            suffix = suffix.saturating_add(1);
            name = ColumnName::new(format!("{wanted}_{suffix}"));
        }
        name
    }

    /// # Errors
    /// Returns [`IrError`] when the filtered plan fails validation.
    pub fn filter(self, keep: TwoValued) -> Result<Self, IrError> {
        let predicate = keep.into_expression();
        validate_predicate(&self.columns, &predicate)?;
        Ok(self.wrap(|input| RelationalExpression::Filter { input, predicate }))
    }

    /// # Errors
    /// Returns [`IrError`] when the projected plan fails validation.
    pub fn project(mut self, items: Vec<(ScalarExpression, ColumnName)>) -> Result<Self, IrError> {
        let items: Vec<_> =
            items.into_iter().map(|(expr, alias)| ProjectionItem { expr, alias }).collect();
        self.columns = project_schema(&self.columns, &items)?;
        Ok(self.wrap(|input| RelationalExpression::Project { input, items }))
    }

    /// # Errors
    /// Returns [`IrError`] when a column is unknown or the plan fails validation.
    pub fn keep(self, columns: &[ColumnName]) -> Result<Self, IrError> {
        let resolved = columns.iter().map(|name| Ok((self.col(name)?, name.clone())));
        let items = resolved.collect::<Result<Vec<_>, IrError>>()?;
        self.project(items)
    }

    /// # Errors
    /// Returns an error when the named input or its plan is invalid.
    pub fn when_empty(self, table: &TableName) -> Result<Self, IrError> {
        use crate::shared::logic::{always, int};

        let input = Self::from_table(self.catalog, table)?
            .project(vec![(int(1), ColumnName::new("present"))])?;
        self.join(JoinKind::Anti, input, always())
    }

    /// # Errors
    /// Returns an error when the count projection cannot be built.
    pub fn count_rows(self, name: ColumnName) -> Result<Self, IrError> {
        self.group(&[], vec![(AggOp::count_star(), name)])
    }

    /// # Errors
    /// Returns [`IrError`] when the grouped plan fails validation.
    pub fn group(
        mut self,
        keys: &[ColumnName],
        aggregates: Vec<(AggOp, ColumnName)>,
    ) -> Result<Self, IrError> {
        let group_by =
            keys.iter().map(|key| self.col_ref(key)).collect::<Result<Vec<_>, IrError>>()?;
        let aggregates: Vec<_> =
            aggregates.into_iter().map(|(op, alias)| AggregateExpression { op, alias }).collect();
        self.columns = aggregate_schema(&self.columns, &group_by, &aggregates)?;
        Ok(self.wrap(|input| RelationalExpression::Aggregate { input, group_by, aggregates }))
    }

    /// # Errors
    /// Returns [`IrError`] when the joined plan fails validation.
    pub fn join(
        mut self,
        kind: JoinKind,
        right: Relation<'c>,
        on: TwoValued,
    ) -> Result<Self, IrError> {
        let right_columns = if std::ptr::eq(self.catalog, right.catalog) {
            right.columns
        } else {
            validate_plan(self.catalog, &right.plan)?
        };
        let (right, on) = (Box::new(right.plan), on.into_expression());
        self.columns = join_schema(kind, self.columns, right_columns, &on)?;
        Ok(self.wrap(|left| RelationalExpression::Join { kind, left, right, on }))
    }

    /// # Errors
    /// Returns [`IrError`] when the renamed plan fails validation.
    pub fn rename(mut self, alias: &RelationName) -> Result<Self, IrError> {
        self.columns = rename_schema(self.columns, alias)?;
        Ok(self.wrap(|input| RelationalExpression::Rename { input, alias: alias.clone() }))
    }

    #[must_use]
    pub fn projected_number(&self, name: &ColumnName) -> Option<ProjectedNumber> {
        if !self.column_type(name).ok()?.is_numeric() {
            return None;
        }
        let expr = self.projected(name)?;
        Some(match constant_number(expr) {
            Some(value) => ProjectedNumber::Constant(value),
            None => match folded_values(expr) {
                FoldedValues { number: true, .. } => ProjectedNumber::ParameterDependent,
                FoldedValues { null: true, .. } => ProjectedNumber::NullOrRow,
                FoldedValues { null: false, number: false } => ProjectedNumber::PerRow,
            },
        })
    }

    pub(crate) fn projected_condition(&self, name: &ColumnName) -> Option<Planned> {
        self.projected(name).map(planned)
    }

    fn projected(&self, name: &ColumnName) -> Option<&ScalarExpression> {
        let RelationalExpression::Project { items, .. } = self.plan() else { return None };
        items.iter().find(|item| item.alias == *name).map(|item| &item.expr)
    }

    fn wrap(self, plan: impl FnOnce(Box<RelationalExpression>) -> RelationalExpression) -> Self {
        Self { plan: plan(Box::new(self.plan)), table: None, ..self }
    }

    fn output_column(&self, name: &ColumnName) -> Result<&OutputColumn, IrError> {
        let mut matches = self.columns.columns.iter().filter(|column| &column.name == name);
        let Some(first) = matches.next() else {
            let table = self.table.as_ref().map(TableName::qualifier);
            return Err(IrError::UnknownColumn(ColumnRef { table, column: name.clone() }));
        };
        if matches.next().is_some() {
            return Err(IrError::AmbiguousColumn(name.clone()));
        }
        Ok(first)
    }
}

// PostgreSQL: folds strict arithmetic with a constant NULL and can discard
// unreachable COALESCE arguments before it checks a constant operand.
fn constant_number(expr: &ScalarExpression) -> Option<ScalarExpression> {
    let null =
        |value: &ScalarExpression| matches!(value, ScalarExpression::Literal(n) if n.is_null());
    match expr {
        ScalarExpression::Column(_) => None,
        ScalarExpression::Literal(_) | ScalarExpression::Parameter(_) => Some(expr.clone()),
        ScalarExpression::Unary { op, expr } => {
            let inner = constant_number(expr)?;
            Some(if null(&inner) { inner } else { ScalarExpression::unary(op.clone(), inner) })
        }
        ScalarExpression::Binary { op: BinaryOp::Coalesce, left, right } => {
            let first = constant_number(left)?;
            if null(&first) {
                return constant_number(right);
            }
            if !folded_values(&first).null {
                return Some(first);
            }
            Some(ScalarExpression::binary(BinaryOp::Coalesce, first, constant_number(right)?))
        }
        ScalarExpression::Binary { op, left, right } => {
            let left = constant_number(left);
            let right = constant_number(right);
            if let Some(value) = left.iter().chain(&right).find(|v| null(v)) {
                return Some(value.clone());
            }
            Some(ScalarExpression::binary(*op, left?, right?))
        }
        ScalarExpression::Case { branches, otherwise } => match chosen(branches, otherwise) {
            Chosen::Value(value) => constant_number(value),
            Chosen::PerRow | Chosen::Unclear => None,
        },
    }
}

struct FoldedValues {
    null: bool,
    number: bool,
}

fn folded_values(expr: &ScalarExpression) -> FoldedValues {
    match expr {
        ScalarExpression::Column(_) => FoldedValues { null: false, number: false },
        ScalarExpression::Literal(value) => {
            FoldedValues { null: value.is_null(), number: !value.is_null() }
        }
        ScalarExpression::Parameter(parameter) => {
            FoldedValues { null: parameter.nullable, number: true }
        }
        ScalarExpression::Unary { expr, .. } => folded_values(expr),
        ScalarExpression::Binary { op, left, right } => {
            let left = folded_values(left);
            let right = folded_values(right);
            if *op == BinaryOp::Coalesce {
                return FoldedValues {
                    null: left.null && right.null,
                    number: left.number || (left.null && right.number),
                };
            }
            // SQL: CASE without ELSE is NULL when a constant condition is not TRUE.
            let skipped = *op == BinaryOp::When && left.number;
            FoldedValues {
                null: skipped || left.null || right.null,
                number: left.number && right.number,
            }
        }
        ScalarExpression::Case { branches, otherwise } => match chosen(branches, otherwise) {
            Chosen::Value(value) => folded_values(value),
            Chosen::PerRow => FoldedValues { null: false, number: false },
            Chosen::Unclear => FoldedValues { null: true, number: true },
        },
    }
}

#[derive(Debug, Clone)]
enum Folded {
    Constant { expr: ScalarExpression, value: CellValue },
    PerRow,
    Unclear { nullable: bool },
}

impl Folded {
    fn constant(expr: ScalarExpression) -> Self {
        match evaluate(&expr, &[], &Row::default(), None) {
            Ok(value) => Self::Constant { expr, value },
            Err(_) => Self::Unclear { nullable: true },
        }
    }

    fn is(&self, expected: &CellValue) -> bool {
        matches!(self, Self::Constant { value, .. } if value == expected)
    }
}

enum Chosen<'e> {
    Value(&'e ScalarExpression),
    PerRow,
    Unclear,
}

// PostgreSQL: drops a CASE branch whose condition folds to FALSE or NULL. A condition that folds to
// TRUE ends the list, and the CASE becomes that branch's value if no other condition is left.
fn chosen<'e>(branches: &'e [CaseBranch], otherwise: &'e ScalarExpression) -> Chosen<'e> {
    for CaseBranch { condition, value } in branches {
        match fold(condition) {
            Folded::Constant { value: CellValue::Bool(true), .. } => return Chosen::Value(value),
            Folded::Constant { .. } => {}
            Folded::PerRow => return Chosen::PerRow,
            Folded::Unclear { .. } => return Chosen::Unclear,
        }
    }
    Chosen::Value(otherwise)
}

// PostgreSQL: folds constants in the value of every CASE branch it keeps, even if a row decides
// whether that branch runs.
fn planned(condition: &ScalarExpression) -> Planned {
    let ScalarExpression::Case { branches, otherwise } = condition else {
        return match fold(condition) {
            Folded::Constant { value: CellValue::Bool(true), .. } | Folded::PerRow => Planned::Kept,
            Folded::Constant { .. } => Planned::Removed,
            Folded::Unclear { .. } => Planned::Unclear,
        };
    };
    let mut reachable = Planned::Kept;
    for CaseBranch { condition, value } in branches {
        match fold(condition) {
            Folded::Constant { value: CellValue::Bool(true), .. } => {
                return planned(value).behind(reachable);
            }
            Folded::Constant { .. } => continue,
            Folded::PerRow => {}
            Folded::Unclear { .. } => reachable = Planned::Unclear,
        }
        let kept = planned(value).behind(reachable);
        if kept != Planned::Removed {
            return kept;
        }
    }
    planned(otherwise).behind(reachable)
}

fn fold(expr: &ScalarExpression) -> Folded {
    match expr {
        ScalarExpression::Column(_) => Folded::PerRow,
        ScalarExpression::Parameter(parameter) => Folded::Unclear { nullable: parameter.nullable },
        // PostgreSQL: leaves a cast or comparison that depends on the session time zone in the
        // query, and a lowered date or time constant does not show whether it came from one.
        ScalarExpression::Literal(
            Literal::Date(_) | Literal::Timestamp(_) | Literal::TimestampTz(_),
        ) => Folded::Unclear { nullable: false },
        ScalarExpression::Literal(_) => Folded::constant(expr.clone()),
        ScalarExpression::Unary { op, expr } => match fold(expr) {
            Folded::Constant { expr, .. } => {
                Folded::constant(ScalarExpression::unary(op.clone(), expr))
            }
            kept @ (Folded::PerRow | Folded::Unclear { .. }) => kept,
        },
        ScalarExpression::Binary { op: BinaryOp::Coalesce, left, right } => {
            let first = fold(left);
            if first.is(&CellValue::Null) { fold(right) } else { first }
        }
        ScalarExpression::Binary { op: op @ (BinaryOp::And | BinaryOp::Or), left, right } => {
            let folded = fold_logical(*op, [fold(left), fold(right)]);
            if may_be_kept_list(expr, &folded) {
                Folded::Unclear { nullable: true }
            } else {
                folded
            }
        }
        ScalarExpression::Binary { op, left, right } => fold_strict(*op, [fold(left), fold(right)]),
        ScalarExpression::Case { branches, otherwise } => match chosen(branches, otherwise) {
            Chosen::Value(value) => fold(value),
            Chosen::PerRow => Folded::PerRow,
            Chosen::Unclear => Folded::Unclear { nullable: true },
        },
    }
}

// PostgreSQL: folds `x IN (a, b)` only if every value is constant, but folds `x = a OR x = b` as
// soon as one side decides it. Both have the same lowered form.
fn may_be_kept_list(expr: &ScalarExpression, folded: &Folded) -> bool {
    fn is_list(expr: &ScalarExpression) -> bool {
        let ScalarExpression::Binary { op, left, right } = expr else { return false };
        *op == BinaryOp::Eq || (*op == BinaryOp::Or && is_list(left) && is_list(right))
    }
    let Folded::Constant { value, .. } = folded else { return false };
    let is_parameter = |node: &&ScalarExpression| matches!(node, ScalarExpression::Parameter(_));
    is_list(expr)
        && (expr.nodes().iter().any(is_parameter)
            || (*value == CellValue::Null && !expr.columns().is_empty()))
}

fn fold_logical(op: BinaryOp, operands: [Folded; 2]) -> Folded {
    let decisive = CellValue::Bool(op == BinaryOp::Or);
    if let Some(decided) = operands.iter().find(|operand| operand.is(&decisive)) {
        return decided.clone();
    }
    match operands {
        [Folded::Constant { expr: left, .. }, Folded::Constant { expr: right, .. }] => {
            Folded::constant(ScalarExpression::binary(op, left, right))
        }
        [Folded::Unclear { .. }, _] | [_, Folded::Unclear { .. }] => {
            Folded::Unclear { nullable: true }
        }
        [Folded::PerRow, _] | [_, Folded::PerRow] => Folded::PerRow,
    }
}

// PostgreSQL: folds a strict operator to NULL when one operand is a constant NULL.
fn fold_strict(op: BinaryOp, operands: [Folded; 2]) -> Folded {
    if let Some(null) = operands.iter().find(|operand| operand.is(&CellValue::Null)) {
        return null.clone();
    }
    match operands {
        [Folded::Constant { expr: left, .. }, Folded::Constant { expr: right, .. }] => {
            Folded::constant(ScalarExpression::binary(op, left, right))
        }
        [Folded::Unclear { nullable: true }, _] | [_, Folded::Unclear { nullable: true }] => {
            Folded::Unclear { nullable: true }
        }
        [Folded::PerRow, _] | [_, Folded::PerRow] => Folded::PerRow,
        [Folded::Unclear { nullable: false }, _] | [_, Folded::Unclear { nullable: false }] => {
            Folded::Unclear { nullable: false }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use sqlws_ir::{Literal, Parameter};

    use super::*;
    use crate::shared::logic::{always, int, is_null};
    use crate::testing::{
        binary, coalesce, column, name, names, plus, schema_catalog, table_relation,
    };

    fn catalog() -> Catalog {
        schema_catalog(&["t: a int, b int", "u: a int"])
    }

    #[test]
    fn relation_constructors() {
        let catalog = catalog();
        let scan_of_t = RelationalExpression::Scan { table: TableName::public("t"), alias: None };
        let t = table_relation(&catalog, "t");
        let from_plan = Relation::from_plan(&catalog, scan_of_t.clone()).unwrap();
        let unknown = Relation::from_table(&catalog, &TableName::public("nope")).err();
        let unknown_table = IrError::UnknownTable(TableName::public("nope").qualifier());
        assert_eq!(t.plan(), &scan_of_t);
        assert_eq!(t.column_names(), names(&["a", "b"]));
        assert_eq!(t.table(), Some(&TableName::public("t")));
        assert_eq!(from_plan.table(), None);
        assert_eq!(from_plan.columns(), t.columns());
        assert_eq!(unknown, Some(unknown_table));
    }

    #[test]
    fn builders_carry_the_output_columns() {
        let catalog = catalog();
        let r = table_relation(&catalog, "t");
        let a = r.col(&name("a")).unwrap();
        let filtered = r.clone().filter(is_null(a.clone())).unwrap();
        let projected = r.clone().project(vec![(a, name("k"))]).unwrap();
        let copies = vec![(AggOp::count_star(), name("copies"))];
        let grouped = r.clone().group(&[name("a")], copies).unwrap();
        assert_eq!(filtered.columns(), r.columns());
        assert_eq!(filtered.table(), None);
        let ty = SqlType::Int.into();
        let k = OutputColumn { qualifier: None, name: name("k"), ty, nullable: true };
        assert_eq!(projected.columns().columns, [k]);
        assert_eq!(projected.table(), None);
        assert_eq!(grouped.column_names(), names(&["a", "copies"]));
        assert_eq!(grouped.column_type(&name("copies")), Ok(SqlType::Int));
        assert!(!grouped.columns().columns[1].nullable);
        assert_eq!(grouped.table(), None);
        for derived in [filtered, projected, grouped] {
            assert_eq!(validate_plan(&catalog, derived.plan()).as_ref(), Ok(derived.columns()));
        }
    }

    #[test]
    fn filters_reject_columns_outside_their_input_scope() {
        let catalog = catalog();
        let other = table_relation(&catalog, "u").col_ref(&name("a")).unwrap();
        let predicate = is_null(ScalarExpression::Column(other.clone()));
        let result = table_relation(&catalog, "t").filter(predicate);
        assert_eq!(result.err(), Some(IrError::UnknownColumn(other)));
    }

    #[test]
    fn joins_resolve_both_plans_in_the_left_catalog() {
        let catalog = catalog();
        let other = schema_catalog(&["u: external text", "v: external int"]);
        let left = table_relation(&catalog, "t");
        let right = table_relation(&other, "u");
        let joined = left.clone().join(JoinKind::Left, right, always()).unwrap();
        assert_eq!(joined.column_names(), names(&["a", "b", "a"]));
        assert_eq!(validate_plan(&catalog, joined.plan()).as_ref(), Ok(joined.columns()));
        let missing = left.join(JoinKind::Inner, table_relation(&other, "v"), always());
        assert_eq!(missing.err(), Some(IrError::UnknownTable(TableName::public("v").qualifier())));
    }

    #[test]
    fn keep_rejects_an_unknown_column() {
        let catalog = catalog();
        let t = table_relation(&catalog, "t");
        let derived = Relation::from_plan(&catalog, t.plan().clone()).unwrap();
        let kept = t.clone().keep(&[name("b"), name("a")]).unwrap();
        let unknown = t.keep(&[name("a"), name("zz")]).unwrap_err();
        let unknown_in_a_plan = derived.keep(&[name("zz")]).unwrap_err();
        assert_eq!(kept.column_names(), names(&["b", "a"]));
        assert_eq!(unknown.to_string(), "unknown column `public.t.zz`");
        assert_eq!(unknown_in_a_plan.to_string(), "unknown column `zz`");
    }

    #[test]
    fn join_needs_renamed_sides() {
        let catalog = catalog();
        let t = table_relation(&catalog, "t");
        let same_scope = t.clone().join(JoinKind::Inner, t.clone(), always());
        let left = t.clone().rename(&RelationName::new("l")).unwrap();
        let right = t.rename(&RelationName::new("r")).unwrap();
        let left_b = left.col_ref(&name("b")).unwrap();
        let joined = left.join(JoinKind::Inner, right, always());
        assert!(matches!(same_scope, Err(IrError::DuplicateTableScope(_))));
        assert_eq!(left_b, ColumnRef::qualified(RelationName::new("l"), name("b")));
        assert_eq!(joined.unwrap().column_names(), names(&["a", "b", "a", "b"]));
    }

    #[test]
    fn col_reports_an_ambiguous_column() {
        let catalog = catalog();
        let u = table_relation(&catalog, "u");
        let joined = table_relation(&catalog, "t").join(JoinKind::Inner, u, always()).unwrap();
        let ambiguous = IrError::AmbiguousColumn(name("a"));
        assert_eq!(joined.col(&name("a")), Err(ambiguous.clone()));
        assert_eq!(joined.col_ref(&name("a")), Err(ambiguous.clone()));
        assert_eq!(joined.column_type(&name("a")), Err(ambiguous));
        assert_eq!(
            joined.col_ref(&name("b")),
            Ok(ColumnRef::qualified(TableName::public("t"), name("b")))
        );
    }

    #[test]
    fn fresh_name_avoids_a_taken_name() {
        let catalog = catalog();
        let r = table_relation(&catalog, "t");
        let (a, b) = (r.col(&name("a")).unwrap(), r.col(&name("b")).unwrap());
        let crowded = r.clone().project(vec![(a, name("a")), (b, name("a_1"))]).unwrap();
        assert_eq!(r.fresh_name("a"), name("a_1"));
        assert_eq!(r.fresh_name("copies"), name("copies"));
        assert_eq!(crowded.fresh_name("a"), name("a_2"));
    }

    fn input(nullable: bool) -> ScalarExpression {
        let position = NonZeroUsize::MIN;
        ScalarExpression::Parameter(Parameter { position, ty: SqlType::Int, nullable })
    }

    fn classified(expr: ScalarExpression) -> ProjectedNumber {
        let catalog = catalog();
        let rows = table_relation(&catalog, "t").project(vec![(expr, name("n"))]).unwrap();
        rows.projected_number(&name("n")).unwrap()
    }

    #[test]
    fn a_parameter_is_constant_and_coalesce_keeps_the_fallback_it_can_reach() {
        let minus_one = |left| binary(BinaryOp::Sub, left, int(1));
        let null = ScalarExpression::Literal(Literal::TypedNull(SqlType::Int));
        let guarded = coalesce(input(true), int(0));
        let cases = [
            (input(true), input(true)),
            (minus_one(input(true)), minus_one(input(true))),
            (plus(column("a"), null.clone()), null.clone()),
            (guarded.clone(), guarded.clone()),
            (coalesce(null.clone(), input(true)), input(true)),
            (coalesce(int(1), column("a")), int(1)),
            (coalesce(minus_one(int(1)), column("a")), minus_one(int(1))),
            (coalesce(input(false), column("a")), input(false)),
            (coalesce(guarded.clone(), column("a")), guarded),
            (coalesce(input(true), null.clone()), coalesce(input(true), null)),
        ];
        for (expr, constant) in cases {
            let text = expr.to_string();
            assert_eq!(classified(expr), ProjectedNumber::Constant(constant), "{text}");
        }
    }

    fn when<const N: usize>(
        branches: [(ScalarExpression, ScalarExpression); N],
        otherwise: ScalarExpression,
    ) -> ScalarExpression {
        let branches = branches.map(|(condition, value)| CaseBranch { condition, value }).into();
        ScalarExpression::Case { branches, otherwise: Box::new(otherwise) }
    }

    fn literal(value: Literal) -> ScalarExpression {
        ScalarExpression::Literal(value)
    }

    fn positive(value: ScalarExpression) -> ScalarExpression {
        binary(BinaryOp::Gt, value, int(0))
    }

    #[test]
    fn a_case_operand_is_constant_only_when_constant_conditions_choose_its_value() {
        let [yes, no] = [true, false].map(|value| move || literal(Literal::Bool(value)));
        let row = || positive(column("a"));
        for (expr, expected) in [
            (when([(yes(), int(1))], column("a")), ProjectedNumber::Constant(int(1))),
            (when([(no(), column("a"))], int(0)), ProjectedNumber::Constant(int(0))),
            (
                when([(literal(Literal::Null), column("a")), (yes(), int(2))], int(0)),
                ProjectedNumber::Constant(int(2)),
            ),
            (when([(yes(), column("a"))], int(0)), ProjectedNumber::PerRow),
            (when([(row(), int(0))], int(0)), ProjectedNumber::PerRow),
            (when([(positive(input(true)), int(0))], int(1)), ProjectedNumber::ParameterDependent),
        ] {
            let text = expr.to_string();
            assert_eq!(classified(expr), expected, "{text}");
        }
    }

    #[test]
    fn planning_removes_a_value_only_behind_constant_conditions() {
        use Planned::{Kept, Removed, Unclear};

        let [yes, no] = [true, false].map(|value| move || literal(Literal::Bool(value)));
        let null = || literal(Literal::Null);
        let day = || literal(Literal::Date(sqlws_ir::Date::from_days(0).unwrap()));
        let row = || positive(column("a"));
        let or = |left, right| binary(BinaryOp::Or, left, right);
        let and = |left, right| binary(BinaryOp::And, left, right);
        let equal = |left, right| binary(BinaryOp::Eq, left, right);
        let missing = |value| is_null(value).into_expression();
        let null_or_null = || or(equal(column("a"), null()), equal(column("a"), null()));
        for (condition, own, after) in [
            (yes(), Kept, Removed),
            (no(), Removed, Kept),
            (null(), Removed, Kept),
            (row(), Kept, Kept),
            (and(no(), row()), Removed, Kept),
            (and(row(), no()), Removed, Kept),
            (and(null(), row()), Kept, Kept),
            (and(yes(), row()), Kept, Kept),
            (or(row(), yes()), Kept, Removed),
            (or(null(), row()), Kept, Kept),
            (equal(column("a"), null()), Removed, Kept),
            (null_or_null(), Unclear, Unclear),
            (or(null_or_null(), yes()), Kept, Removed),
            (or(equal(int(1), null()), null()), Removed, Kept),
            (equal(plus(int(1), int(1)), int(2)), Kept, Removed),
            (positive(coalesce(int(1), column("a"))), Kept, Removed),
            (positive(coalesce(column("a"), int(0))), Kept, Kept),
            (missing(int(1)), Removed, Kept),
            (missing(null()), Kept, Removed),
            (missing(column("a")), Kept, Kept),
            (positive(input(true)), Unclear, Unclear),
            (and(positive(input(true)), no()), Removed, Kept),
            (equal(column("a"), input(true)), Unclear, Unclear),
            (equal(column("a"), input(false)), Kept, Kept),
            (equal(day(), day()), Unclear, Unclear),
            (missing(day()), Unclear, Unclear),
            (equal(column("d"), day()), Kept, Kept),
            (when([(yes(), no())], null()), Removed, Kept),
            (when([(row(), no())], no()), Kept, Kept),
        ] {
            let text = condition.to_string();
            let first = when([(condition.clone(), yes())], no());
            assert_eq!(planned(&first), own, "its own value behind {text}");
            let nested = when([(row(), first.clone())], no());
            assert_eq!(planned(&nested), own, "a nested value behind {text}");
            let last = when([(condition, no())], yes());
            assert_eq!(planned(&last), after, "a later value behind {text}");
        }
        let after_true = when([(row(), no()), (yes(), no()), (row(), yes())], yes());
        assert_eq!(planned(&after_true), Removed);
        let unclear_then_true = when([(positive(input(true)), no()), (yes(), yes())], no());
        assert_eq!(planned(&unclear_then_true), Unclear);
        let before_unclear = when([(row(), yes()), (positive(input(true)), no())], no());
        assert_eq!(planned(&before_unclear), Kept);
    }

    #[test]
    fn a_list_with_a_parameter_never_shows_that_planning_removes_a_value() {
        use Planned::{Kept, Removed, Unclear};

        let [yes, no] = [true, false].map(|value| move || literal(Literal::Bool(value)));
        let null = || literal(Literal::Null);
        let or = |left, right| binary(BinaryOp::Or, left, right);
        let equal = |left, right| binary(BinaryOp::Eq, left, right);
        let list = |value: ScalarExpression, items: [ScalarExpression; 2]| {
            let [first, second] = items;
            or(equal(value.clone(), first), equal(value, second))
        };
        for (condition, expected) in [
            (list(int(1), [int(1), input(false)]), Unclear),
            (list(int(1), [input(true), int(1)]), Unclear),
            (or(equal(int(1), int(1)), list(int(1), [int(2), input(false)])), Unclear),
            (list(null(), [input(true), input(true)]), Unclear),
            (list(input(false), [null(), null()]), Unclear),
            (list(int(1), [int(1), column("a")]), Kept),
            (list(int(1), [int(1), int(2)]), Kept),
            (list(int(1), [int(2), int(3)]), Removed),
            (or(yes(), positive(input(true))), Kept),
        ] {
            let text = condition.to_string();
            assert_eq!(planned(&when([(condition, yes())], no())), expected, "{text}");
        }
    }

    #[test]
    fn a_column_beside_a_parameter_folds_only_when_coalesce_can_drop_it() {
        let a = || column("a");
        for (expr, expected) in [
            (coalesce(input(true), a()), ProjectedNumber::ParameterDependent),
            (coalesce(plus(a(), input(true)), int(0)), ProjectedNumber::ParameterDependent),
            (coalesce(plus(a(), input(false)), int(0)), ProjectedNumber::PerRow),
            (coalesce(a(), input(true)), ProjectedNumber::PerRow),
            (plus(a(), coalesce(input(true), column("b"))), ProjectedNumber::PerRow),
            (plus(a(), input(true)), ProjectedNumber::NullOrRow),
            (a(), ProjectedNumber::PerRow),
            (binary(BinaryOp::When, always().into_expression(), a()), ProjectedNumber::NullOrRow),
            (
                binary(BinaryOp::When, is_null(a()).into_expression(), int(1)),
                ProjectedNumber::PerRow,
            ),
        ] {
            let text = expr.to_string();
            assert_eq!(classified(expr), expected, "{text}");
        }
    }
}
