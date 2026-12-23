use std::collections::BTreeSet;
use std::fmt;

use super::integer::{ColumnSource, Reading};

use sqlws_ir::{
    BinaryOp, ColumnName, ColumnRef, ColumnType, IrError, OutputColumn, OutputSchema, RelationName,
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
    pub(super) target: ColumnRef,
    pub(super) ty: ColumnType,
    pub(super) merged: bool,
    pub(super) source: ColumnSource,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ColumnForm {
    Direct,
    Relabeled,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum ScopeOrigin {
    Table { hidden: &'static [&'static str], written_parts: usize },
    Cte,
    UsingAlias,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TableScope {
    origin: ScopeOrigin,
    pub(super) scope_name: TableQualifier,
    pub(super) columns: Vec<BoundColumn>,
}

impl TableScope {
    pub(super) fn from_schema(
        scope_name: TableQualifier,
        schema: &OutputSchema,
        origin: ScopeOrigin,
    ) -> Self {
        let bind = |col: &OutputColumn| {
            let target = ColumnRef::qualified(scope_name.clone(), col.name.clone());
            BoundColumn {
                name: col.name.clone(),
                target,
                ty: col.ty,
                merged: false,
                source: ColumnSource::stored(col.ty),
            }
        };
        let columns = schema.columns.iter().map(bind).collect();
        Self { origin, scope_name, columns }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FromScope {
    visible: Vec<BoundColumn>,
    tables: Vec<TableScope>,
}

impl FromScope {
    pub(super) fn column_form(&self, name: &ColumnRef) -> ColumnForm {
        if let Ok(column) = self.bound(name)
            && column.merged
            && let Ok(source) = self.bound(&column.target)
            && column.ty.typmod != source.ty.typmod
        {
            return ColumnForm::Relabeled;
        }
        ColumnForm::Direct
    }

    pub(super) fn from_table(table: TableScope) -> Self {
        Self { visible: Vec::new(), tables: Vec::new() }.extend_on(table)
    }

    pub(super) fn has_scope(&self, name: &TableQualifier) -> bool {
        self.tables.iter().any(|existing| existing.scope_name.conflicts_with(name))
    }

    pub(super) fn visible(&self) -> &[BoundColumn] {
        &self.visible
    }

    fn sources(&self, column: &ColumnRef) -> impl Iterator<Item = &ColumnSource> {
        let columns = self.visible.iter().chain(self.tables.iter().flat_map(|t| &t.columns));
        let reads = |bound: &&BoundColumn| {
            bound.target == *column || (column.table.is_none() && bound.name == column.column)
        };
        columns.filter(reads).map(|bound| &bound.source)
    }

    // PostgreSQL: folds a value that reads no row, and COALESCE with such a first argument.
    pub(super) fn is_constant(&self, expr: &ScalarExpression) -> bool {
        if let ScalarExpression::Column(column) = expr {
            return self.sources(column).any(|source| source.constant);
        }
        let operands = expr.children();
        let coalesce = matches!(expr, ScalarExpression::Binary { op: BinaryOp::Coalesce, .. });
        let folded = if coalesce { 1 } else { operands.len() };
        operands.into_iter().take(folded).all(|operand| self.is_constant(operand))
    }

    pub(super) fn reads_constant_column(&self, expr: &ScalarExpression) -> bool {
        let mut sources = expr.columns().into_iter().flat_map(|column| self.sources(column));
        sources.any(|source| source.constant)
    }

    pub(super) fn reads_quotient(&self, expr: &ScalarExpression) -> bool {
        let divides = |node: &&ScalarExpression| {
            matches!(node, ScalarExpression::Binary { op: BinaryOp::Div(_) | BinaryOp::Rem, .. })
        };
        let mut sources = expr.columns().into_iter().flat_map(|column| self.sources(column));
        expr.nodes().iter().any(divides)
            || sources.any(|source| source.reading == Reading::Quotient)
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
    // outer scopes. A CTE or the result of a join has no implicit system columns.
    fn has_system_column(&self, name: &ColumnName) -> bool {
        matches!(self.tables.as_slice(),
            [TableScope { origin: ScopeOrigin::Table { hidden, .. }, .. }] if hidden.contains(&name.as_str()))
    }

    pub(super) fn bound(&self, column: &ColumnRef) -> Result<&BoundColumn, IrError> {
        self.lookup(column)?.ok_or_else(|| IrError::UnknownColumn(column.clone()))
    }

    fn table(&self, name: &TableQualifier) -> Result<Option<&TableScope>, IrError> {
        let mut matches = self.tables.iter().filter(|table| name.matches_scope(&table.scope_name));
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
            ScopeOrigin::Cte | ScopeOrigin::UsingAlias => 1,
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
        self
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
            self.tables.push(TableScope { origin, scope_name, columns: merged });
        }
        self
    }

    pub(super) fn resolve_ref(&self, col_ref: ColumnRef) -> Result<ColumnRef, IrError> {
        if self
            .tables
            .iter()
            .flat_map(|table| &table.columns)
            .any(|col| col.name != col.target.column)
        {
            return Ok(self.bound(&col_ref)?.target.clone());
        }
        let Some(qualifier) = &col_ref.table else {
            let mut matches = self.visible.iter().filter(|col| col.name == col_ref.column);
            if let Some(first) = matches.next()
                && first.merged
                && matches.next().is_none()
            {
                return Ok(first.target.clone());
            }
            return Ok(col_ref);
        };
        let Some(scope) = self.table(qualifier)? else { return Ok(col_ref) };
        if scope.origin != ScopeOrigin::UsingAlias {
            return Ok(col_ref);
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
    use sqlws_ir::{ColumnName, ColumnRef, IrError, RelationName, SqlType, TableName};

    use super::{
        BoundColumn, FromScope, JoinSide, JoinUsingError, ScopeOrigin, TableScope,
        resolve_unique_column,
    };

    #[test]
    fn from_scope_resolve_ref_and_unique_lookup() {
        let q = |t: &str, c: &str| ColumnRef::qualified(RelationName::new(t), ColumnName::new(c));
        let u = |c: &str| ColumnRef::unqualified(ColumnName::new(c));
        let col = |t: &str, c: &str| BoundColumn {
            name: ColumnName::new(c),
            target: q(t, c),
            ty: SqlType::Int.into(),
            merged: false,
            source: super::ColumnSource::stored(SqlType::Int.into()),
        };
        let table = |name: &str, columns: Vec<BoundColumn>| TableScope {
            origin: ScopeOrigin::Table { hidden: &[], written_parts: 1 },
            scope_name: TableName::public(name).qualifier(),
            columns,
        };
        let left = table("a", vec![col("a", "x"), col("a", "a_only")]);
        let right = table("b", vec![col("b", "x"), col("b", "b_only")]);
        let merged = vec![BoundColumn { merged: true, ..col("a", "x") }];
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
            assert_eq!(scope.resolve_ref(column.clone()), expected, "{column:?}");
        }

        let after_on = scope.extend_on(table("c", vec![col("c", "x")]));
        assert_eq!(after_on.resolve_ref(u("x")), Ok(u("x")));
        assert_eq!(after_on.resolve_ref(q("j", "x")), Ok(q("a", "x")));
        let x = ColumnName::new("x");
        let ambiguous = JoinUsingError::AmbiguousColumn { column: x.clone(), side: JoinSide::Left };
        assert_eq!(resolve_unique_column(after_on.visible(), &x, JoinSide::Left), Err(ambiguous));
    }
}
