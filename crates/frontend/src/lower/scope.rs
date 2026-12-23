use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;

use sqlparser::ast::{Query, Spanned};
use sqlparser::tokenizer::Span;

use super::integer::IntegerResult;
use super::rank::Ranking;
use super::scalar::ScalarValue;

use sqlws_ir::{
    ColumnName, ColumnRef, ColumnType, IrError, OutputColumn, OutputSchema, RelationName,
    ScalarExpression, TableQualifier,
};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum JoinSide {
    Left,
    Right,
}

impl fmt::Display for JoinSide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Left => f.write_str("left"),
            Self::Right => f.write_str("right"),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
pub enum JoinUsingError {
    #[error("column name `{0}` appears more than once in USING clause")]
    DuplicateColumn(ColumnName),

    #[error("column `{column}` specified in USING clause does not exist in {side} table")]
    MissingColumn { column: ColumnName, side: JoinSide },

    #[error("common column name `{column}` appears more than once in {side} table")]
    AmbiguousColumn { column: ColumnName, side: JoinSide },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct BoundColumn {
    pub(super) name: ColumnName,
    pub(super) target: ScalarExpression,
    pub(super) ty: ColumnType,
    pub(super) merged: Option<ColumnForm>,
    pub(super) integer: IntegerResult,
}

impl BoundColumn {
    pub(super) fn form(&self) -> ColumnForm {
        self.merged.unwrap_or(ColumnForm::Direct)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ColumnForm {
    Direct,
    Relabeled,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum ScopeOrigin {
    Table { hidden: &'static [&'static str], written_parts: usize },
    Query,
    UnnamedQuery,
    UsingAlias,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TableScope {
    origin: ScopeOrigin,
    pub(super) scope_name: TableQualifier,
    pub(super) columns: Vec<BoundColumn>,
    pub(super) ranking: Option<Ranking>,
}

impl TableScope {
    pub(super) fn from_schema(
        scope_name: TableQualifier,
        schema: &OutputSchema,
        origin: ScopeOrigin,
    ) -> Self {
        let bind = |col: &OutputColumn| {
            let source = ColumnRef::qualified(scope_name.clone(), col.name.clone());
            BoundColumn {
                name: col.name.clone(),
                target: ScalarExpression::Column(source),
                ty: col.ty,
                merged: None,
                integer: IntegerResult::Integer,
            }
        };
        let columns = schema.columns.iter().map(bind).collect();
        Self { origin, scope_name, columns, ranking: None }
    }

    fn renames(&self, column: &BoundColumn) -> bool {
        let ScalarExpression::Column(target) = &column.target else { return true };
        target.column != column.name || target.table.as_ref() != Some(&self.scope_name)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct FromScope {
    visible: Vec<BoundColumn>,
    tables: Vec<TableScope>,
    hidden: &'static [&'static str],
    scalars: BTreeMap<Span, ScalarValue>,
}

impl FromScope {
    pub(super) fn column_form(&self, name: &ColumnRef) -> ColumnForm {
        self.bound(name).map_or(ColumnForm::Direct, BoundColumn::form)
    }

    pub(super) fn from_table(table: TableScope) -> Self {
        let hidden = match table.origin {
            ScopeOrigin::Table { hidden, .. } => hidden,
            ScopeOrigin::Query | ScopeOrigin::UnnamedQuery | ScopeOrigin::UsingAlias => &[],
        };
        Self { hidden, ..Self::default().extend_on(table) }
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    /// `name`, with `_` appended until it differs from every table name in scope.
    pub(super) fn free_scope(&self, mut name: String) -> RelationName {
        while self.has_scope(&TableQualifier::unqualified(RelationName::new(name.clone()))) {
            name.push('_');
        }
        RelationName::new(name)
    }

    pub(super) fn scalar_count(&self) -> usize {
        self.scalars.len()
    }

    pub(super) fn scalar(&self, query: &Query) -> Option<&ScalarValue> {
        self.scalars.get(&query.span())
    }

    pub(super) fn add_scalar(&mut self, query: &Query, value: ScalarValue) {
        self.scalars.insert(query.span(), value);
    }

    /// Whether the plan of these rows also has columns that no name in the query can read.
    fn has_hidden_columns(&self) -> bool {
        self.is_empty() || !self.scalars.is_empty()
    }

    pub(super) fn ranking(&self) -> Option<&Ranking> {
        self.tables.iter().find_map(|table| table.ranking.as_ref())
    }

    /// Whether `column` names a `row_number()` column, which no other lookup finds.
    pub(super) fn reads_rank(&self, column: &ColumnRef) -> bool {
        self.tables.iter().any(|table| {
            table.ranking.as_ref().is_some_and(|ranking| ranking.name == column.column)
                && column.table.as_ref().is_none_or(|name| name.matches_scope(&table.scope_name))
        })
    }

    pub(super) fn has_scope(&self, name: &TableQualifier) -> bool {
        self.named_tables().any(|existing| existing.scope_name.conflicts_with(name))
    }

    // PostgreSQL: a subquery without an alias shows its columns but has no name to qualify them.
    fn named_tables(&self) -> impl Iterator<Item = &TableScope> {
        self.tables.iter().filter(|table| table.origin != ScopeOrigin::UnnamedQuery)
    }

    pub(super) fn visible(&self) -> &[BoundColumn] {
        &self.visible
    }

    // PostgreSQL: In a subquery a matching table name hides the outer table even if the column is missing.
    pub(super) fn lookup(&self, column: &ColumnRef) -> Result<Option<&BoundColumn>, IrError> {
        let columns = if let Some(name) = &column.table {
            let Some(table) = self.table(name)? else { return Ok(None) };
            table.columns.as_slice()
        } else {
            self.visible()
        };
        let mut matches = columns.iter().filter(|c| c.name == column.column);
        let first = matches.next();
        if first.is_none() && (column.table.is_some() || self.has_system_column(&column.column)) {
            return Err(IrError::UnknownColumn(column.clone()));
        }
        if matches.next().is_some() {
            return Err(IrError::AmbiguousColumn(column.column.clone()));
        }
        Ok(first)
    }

    // PostgreSQL: A single base relation exposes hidden system columns before the search reaches
    // outer scopes. A CTE, a subquery or the result of a join has no implicit system columns.
    fn has_system_column(&self, name: &ColumnName) -> bool {
        self.hidden.contains(&name.as_str())
    }

    pub(super) fn bound(&self, column: &ColumnRef) -> Result<&BoundColumn, IrError> {
        self.lookup(column)?.ok_or_else(|| IrError::UnknownColumn(column.clone()))
    }

    /// The column that a lowered expression reads as `target`, such as the source of a date/time
    /// computation that changes nothing.
    pub(super) fn bound_to(&self, target: &ColumnRef) -> Option<&BoundColumn> {
        let mut columns = self.tables.iter().flat_map(|table| &table.columns);
        let reads =
            |column: &&BoundColumn| column.target == ScalarExpression::Column(target.clone());
        columns.find(reads).or_else(|| self.bound(target).ok())
    }

    fn table(&self, name: &TableQualifier) -> Result<Option<&TableScope>, IrError> {
        let mut matches = self.named_tables().filter(|table| name.matches_scope(&table.scope_name));
        let first = matches.next();
        // PostgreSQL: resolves the table qualifier before the column name, so `orders.c`
        // is ambiguous whenever two FROM items named `orders` (in different schemas) match.
        if first.is_some() && matches.next().is_some() {
            return Err(IrError::AmbiguousTable(name.name().clone()));
        }
        Ok(first)
    }

    pub(super) fn exposes_qualifier(
        &self,
        name: &TableQualifier,
        parts: usize,
    ) -> Result<bool, IrError> {
        let Some(table) = self.table(name)? else { return Ok(false) };
        let visible = match table.origin {
            ScopeOrigin::Table { written_parts, .. } => written_parts,
            ScopeOrigin::Query | ScopeOrigin::UnnamedQuery | ScopeOrigin::UsingAlias => 1,
        };
        Ok(parts <= visible)
    }

    pub(super) fn qualified(&self, name: &TableQualifier) -> Result<&[BoundColumn], IrError> {
        let table = self.table(name)?.ok_or_else(|| IrError::UnknownTable(name.clone()))?;
        Ok(&table.columns)
    }

    pub(super) fn extend_on(mut self, right: TableScope) -> Self {
        self.visible.extend(right.columns.iter().cloned());
        self.tables.push(right);
        self.hidden = &[];
        self
    }

    // PostgreSQL: Unlike a join, a comma-separated FROM list keeps the hidden system columns of
    // each item that is a single base relation.
    pub(super) fn extend_list(mut self, item: Self) -> Self {
        self.visible.extend(item.visible);
        self.tables.extend(item.tables);
        if self.hidden.is_empty() {
            self.hidden = item.hidden;
        }
        self
    }

    // SQL: NATURAL JOIN merges every column name that both sides show, in the order of the left side.
    pub(super) fn shared_names(&self, right: &TableScope) -> Vec<ColumnName> {
        let shared = |col: &&BoundColumn| right.columns.iter().any(|other| other.name == col.name);
        self.visible.iter().filter(shared).map(|col| col.name.clone()).collect()
    }

    // SQL: JOIN USING emits merged columns in USING order, then remaining left visible columns,
    // then remaining right columns, while preserving original table namespaces and any USING alias.
    pub(super) fn extend_using(
        mut self,
        right: TableScope,
        merged: Vec<BoundColumn>,
        alias: Option<RelationName>,
    ) -> Self {
        let using_names: BTreeSet<&ColumnName> = merged.iter().map(|col| &col.name).collect();
        let unmerged = |col: &&BoundColumn| !using_names.contains(&col.name);
        let left_only = self.visible.iter().filter(unmerged);
        let right_only = right.columns.iter().filter(unmerged);
        self.visible = merged.iter().chain(left_only).chain(right_only).cloned().collect();
        self.tables.push(right);
        if let Some(alias_name) = alias {
            let scope_name = TableQualifier::unqualified(alias_name);
            let origin = ScopeOrigin::UsingAlias;
            self.tables.push(TableScope { origin, scope_name, columns: merged, ranking: None });
        }
        self.hidden = &[];
        self
    }

    /// The merged columns that no single input column holds, each under its first name.
    pub(super) fn computed(&self) -> Vec<(ColumnName, ScalarExpression)> {
        let mut computed: Vec<(ColumnName, ScalarExpression)> = Vec::new();
        for column in self.visible.iter().chain(self.tables.iter().flat_map(|t| &t.columns)) {
            if !matches!(column.target, ScalarExpression::Column(_))
                && computed.iter().all(|(_, target)| *target != column.target)
            {
                computed.push((column.name.clone(), column.target.clone()));
            }
        }
        computed
    }

    pub(super) fn retarget(mut self, targets: &BTreeMap<ScalarExpression, ColumnRef>) -> Self {
        let columns = self.tables.iter_mut().flat_map(|table| &mut table.columns);
        for column in self.visible.iter_mut().chain(columns) {
            if let Some(target) = targets.get(&column.target) {
                column.target = ScalarExpression::Column(target.clone());
            }
        }
        for value in self.scalars.values_mut() {
            let Ok(expr) = value.expr.try_map_columns(&mut |column| {
                let column =
                    targets.get(&ScalarExpression::Column(column.clone())).unwrap_or(column);
                Ok::<_, Infallible>(ScalarExpression::Column(column.clone()))
            });
            value.expr = expr;
        }
        self
    }

    pub(super) fn resolve_ref(&self, col_ref: ColumnRef) -> Result<ScalarExpression, IrError> {
        if self.has_hidden_columns()
            || self.tables.iter().filter(|table| table.origin != ScopeOrigin::UsingAlias).any(
                |table| {
                    table.origin == ScopeOrigin::UnnamedQuery
                        || table.columns.iter().any(|col| table.renames(col))
                },
            )
        {
            return Ok(self.bound(&col_ref)?.target.clone());
        }
        let Some(qualifier) = &col_ref.table else {
            let mut matches = self.visible.iter().filter(|col| col.name == col_ref.column);
            if let Some(first) = matches.next()
                && first.merged.is_some()
                && matches.next().is_none()
            {
                return Ok(first.target.clone());
            }
            return Ok(ScalarExpression::Column(col_ref));
        };
        let Some(scope) = self.table(qualifier)? else {
            return Ok(ScalarExpression::Column(col_ref));
        };
        if scope.origin != ScopeOrigin::UsingAlias {
            return Ok(ScalarExpression::Column(col_ref));
        }
        scope
            .columns
            .iter()
            .find(|col| col.name == col_ref.column)
            .map(|col| col.target.clone())
            .ok_or(IrError::UnknownColumn(col_ref))
    }
}

pub(super) fn resolve_unique_column<'a>(
    columns: &'a [BoundColumn],
    column: &ColumnName,
    side: JoinSide,
) -> Result<&'a BoundColumn, JoinUsingError> {
    let mut matches = columns.iter().filter(|col| &col.name == column);
    let Some(first) = matches.next() else {
        return Err(JoinUsingError::MissingColumn { column: column.clone(), side });
    };
    if matches.next().is_some() {
        return Err(JoinUsingError::AmbiguousColumn { column: column.clone(), side });
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{
        ColumnName, ColumnRef, IrError, RelationName, ScalarExpression, SqlType, TableQualifier,
    };

    use super::{
        BoundColumn, ColumnForm, FromScope, JoinSide, JoinUsingError, ScopeOrigin, TableScope,
        resolve_unique_column,
    };

    #[test]
    fn from_scope_resolve_ref_and_unique_lookup() {
        let q = |t: &str, c: &str| ColumnRef::qualified(RelationName::new(t), ColumnName::new(c));
        let u = |c: &str| ColumnRef::unqualified(ColumnName::new(c));
        let col = |t: &str, c: &str| BoundColumn {
            name: ColumnName::new(c),
            target: ScalarExpression::Column(q(t, c)),
            ty: SqlType::Int.into(),
            merged: None,
            integer: super::IntegerResult::Integer,
        };
        let table = |name: &str, columns: Vec<BoundColumn>| TableScope {
            origin: ScopeOrigin::Table { hidden: &[], written_parts: 1 },
            scope_name: TableQualifier::unqualified(RelationName::new(name)),
            columns,
            ranking: None,
        };
        let left = table("a", vec![col("a", "x"), col("a", "a_only")]);
        let right = table("b", vec![col("b", "x"), col("b", "b_only")]);
        let merged = vec![BoundColumn { merged: Some(ColumnForm::Direct), ..col("a", "x") }];
        let scope =
            FromScope::from_table(left).extend_using(right, merged, Some(RelationName::new("j")));
        let resolved = [
            (u("x"), Ok(q("a", "x"))),
            (u("a_only"), Ok(u("a_only"))),
            (q("b", "x"), Ok(q("b", "x"))),
            (q("j", "x"), Ok(q("a", "x"))),
            (q("j", "a_only"), Err(IrError::UnknownColumn(q("j", "a_only")))),
        ];
        for (column, expected) in resolved {
            let expected = expected.map(ScalarExpression::Column);
            assert_eq!(scope.resolve_ref(column.clone()), expected, "{column:?}");
        }

        let after_on = scope.extend_on(table("c", vec![col("c", "x")]));
        assert_eq!(after_on.resolve_ref(u("x")), Ok(ScalarExpression::Column(u("x"))));
        assert_eq!(after_on.resolve_ref(q("j", "x")), Ok(ScalarExpression::Column(q("a", "x"))));
        let x = ColumnName::new("x");
        let ambiguous = JoinUsingError::AmbiguousColumn { column: x.clone(), side: JoinSide::Left };
        assert_eq!(resolve_unique_column(after_on.visible(), &x, JoinSide::Left), Err(ambiguous));
    }
}
