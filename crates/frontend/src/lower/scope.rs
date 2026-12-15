use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use sqlws_ir::{
    ColumnName, ColumnRef, IrError, NumericTypmod, OutputSchema, RelationName, SqlType,
    TableQualifier,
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
    pub(super) ty: SqlType,
    pub(super) numeric_typmod: Option<NumericTypmod>,
    pub(super) merged: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ColumnForm {
    Direct,
    Relabeled,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum ScopeOrigin {
    Table,
    Cte,
    UsingAlias,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct QualifiedScope {
    pub(super) origin: ScopeOrigin,
    pub(super) columns: Vec<BoundColumn>,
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
        let columns = schema
            .columns
            .iter()
            .map(|col| BoundColumn {
                name: col.name.clone(),
                target: ColumnRef::qualified(scope_name.clone(), col.name.clone()),
                ty: col.ty,
                numeric_typmod: col.numeric_typmod,
                merged: false,
            })
            .collect();
        Self { origin, scope_name, columns }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FromScope {
    visible: Vec<BoundColumn>,
    qualified: BTreeMap<TableQualifier, QualifiedScope>,
}

impl FromScope {
    pub(super) fn column_form(&self, name: &ColumnRef) -> ColumnForm {
        if let Ok(column) = self.bound(name)
            && column.merged
            && let Ok(source) = self.bound(&column.target)
            && column.numeric_typmod != source.numeric_typmod
        {
            return ColumnForm::Relabeled;
        }
        ColumnForm::Direct
    }

    pub(super) fn from_table(table: TableScope) -> Self {
        let visible = table.columns.clone();
        let mut qualified = BTreeMap::new();
        qualified.insert(
            table.scope_name,
            QualifiedScope { origin: table.origin, columns: table.columns },
        );
        Self { visible, qualified }
    }

    pub(super) fn has_scope(&self, name: &TableQualifier) -> bool {
        self.qualified.keys().any(|existing| existing.conflicts_with(name))
    }

    pub(super) fn visible(&self) -> &[BoundColumn] {
        &self.visible
    }

    // In a subquery a matching table name hides the outer table even if the column is missing.
    pub(super) fn lookup(&self, column: &ColumnRef) -> Result<Option<&BoundColumn>, IrError> {
        let columns = if let Some(table) = &column.table {
            if !self.qualified.keys().any(|name| table.matches_scope(name)) {
                return Ok(None);
            }
            self.qualified(table)?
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

    // A single base relation exposes hidden system columns before the search reaches
    // outer scopes. A CTE or the result of a join has no implicit system columns.
    fn has_system_column(&self, name: &ColumnName) -> bool {
        self.qualified.len() == 1
            && self.qualified.values().any(|scope| scope.origin == ScopeOrigin::Table)
            && matches!(name.as_str(), "ctid" | "tableoid" | "xmin" | "xmax" | "cmin" | "cmax")
    }

    pub(super) fn bound(&self, column: &ColumnRef) -> Result<&BoundColumn, IrError> {
        self.lookup(column)?.ok_or_else(|| IrError::UnknownColumn(column.clone()))
    }

    pub(super) fn qualified(&self, name: &TableQualifier) -> Result<&[BoundColumn], IrError> {
        let mut matches = self.qualified.iter().filter(|(scope, _)| name.matches_scope(scope));
        let Some((_, first)) = matches.next() else {
            return Err(IrError::UnknownTable(name.clone()));
        };
        if matches.next().is_some() {
            return Err(IrError::AmbiguousTable(name.name().clone()));
        }
        Ok(first.columns.as_slice())
    }

    pub(super) fn extend_on(mut self, right: TableScope) -> Self {
        self.visible.extend(right.columns.iter().cloned());
        self.qualified.insert(
            right.scope_name,
            QualifiedScope { origin: right.origin, columns: right.columns },
        );
        self
    }

    // SQL JOIN USING emits merged columns in USING order, then remaining left visible columns,
    // then remaining right columns, while preserving original table namespaces and any USING alias.
    pub(super) fn extend_using(
        mut self,
        right: TableScope,
        merged: Vec<BoundColumn>,
        alias: Option<RelationName>,
    ) -> Self {
        let using_names: BTreeSet<ColumnName> = merged.iter().map(|col| col.name.clone()).collect();
        let mut visible = Vec::with_capacity(
            self.visible.len().saturating_add(right.columns.len()).saturating_sub(merged.len()),
        );
        visible.extend(merged.iter().cloned());
        visible.extend(self.visible.into_iter().filter(|col| !using_names.contains(&col.name)));
        visible
            .extend(right.columns.iter().filter(|col| !using_names.contains(&col.name)).cloned());
        self.visible = visible;
        self.qualified.insert(
            right.scope_name,
            QualifiedScope { origin: right.origin, columns: right.columns },
        );
        if let Some(alias_name) = alias {
            self.qualified.insert(
                TableQualifier::unqualified(alias_name),
                QualifiedScope { origin: ScopeOrigin::UsingAlias, columns: merged },
            );
        }
        self
    }

    pub(super) fn resolve_ref(&self, col_ref: ColumnRef) -> Result<ColumnRef, IrError> {
        match &col_ref.table {
            None => {
                let mut matches = self.visible.iter().filter(|col| col.name == col_ref.column);
                let Some(first) = matches.next() else {
                    return Ok(col_ref);
                };
                if first.merged && matches.next().is_none() {
                    Ok(first.target.clone())
                } else {
                    Ok(col_ref)
                }
            }
            Some(qualifier) => {
                let mut matches =
                    self.qualified.iter().filter(|(scope, _)| qualifier.matches_scope(scope));
                let Some((_, scope)) = matches.next() else {
                    return Ok(col_ref);
                };
                // PostgreSQL resolves the table qualifier before the column name, so `orders.c`
                // is ambiguous whenever two FROM items named `orders` (in different schemas) match.
                if matches.next().is_some() {
                    return Err(IrError::AmbiguousTable(qualifier.name().clone()));
                }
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
    use sqlws_ir::{ColumnName, ColumnRef, IrError, RelationName, SqlType, TableName, TypeContext};

    use super::{
        BoundColumn, FromScope, JoinSide, JoinUsingError, ScopeOrigin, TableScope,
        resolve_unique_column,
    };
    use crate::{FrontendError, LoweredQuery, SchemaSpec, parse_and_lower_sql, parse_schema_toml};

    const SCHEMA_TOML: &str = r#"
[[tables]]
name = "a"
columns = [
  { name = "x", type = "int", nullable = false },
  { name = "y", type = "int", nullable = false },
  { name = "a_only", type = "text", nullable = true },
  { name = "day", type = "date", nullable = false },
]

[[tables]]
name = "b"
columns = [
  { name = "x", type = "int", nullable = false },
  { name = "z", type = "int", nullable = false },
  { name = "b_only", type = "text", nullable = true },
  { name = "day", type = "timestamp", nullable = false },
]

[[tables]]
name = "c"
columns = [
  { name = "x", type = "int", nullable = false },
  { name = "y", type = "int", nullable = false },
  { name = "z", type = "int", nullable = false },
  { name = "c_only", type = "int", nullable = true },
]

[[tables]]
name = "d"
columns = [
  { name = "k", type = "int", nullable = false },
  { name = "day", type = "date", nullable = false },
]
"#;

    fn schema() -> SchemaSpec {
        parse_schema_toml(SCHEMA_TOML).expect("schema should parse")
    }

    fn lower_ok(sql: &str) -> LoweredQuery {
        let s = schema();
        parse_and_lower_sql(sql, s.catalog(), s.session()).expect("query should lower")
    }

    fn lower_err(sql: &str) -> FrontendError {
        let s = schema();
        parse_and_lower_sql(sql, s.catalog(), s.session()).expect_err("query should fail")
    }

    fn output_names(lowered: &LoweredQuery) -> Vec<&str> {
        lowered.output_schema.columns.iter().map(|col| col.name.as_str()).collect()
    }

    #[test]
    fn join_side_and_error_display_messages_match_contract() {
        assert_eq!(JoinSide::Left.to_string(), "left");
        assert_eq!(JoinSide::Right.to_string(), "right");
        assert_eq!(
            JoinUsingError::DuplicateColumn(ColumnName::new("x")).to_string(),
            "column name `x` appears more than once in USING clause"
        );
        assert_eq!(
            JoinUsingError::MissingColumn { column: ColumnName::new("x"), side: JoinSide::Left }
                .to_string(),
            "column `x` specified in USING clause does not exist in left table"
        );
        assert_eq!(
            JoinUsingError::AmbiguousColumn { column: ColumnName::new("x"), side: JoinSide::Right }
                .to_string(),
            "common column name `x` appears more than once in right table"
        );
    }

    #[test]
    fn from_scope_resolve_ref_and_unique_lookup() {
        let q = |t: &str, c: &str| ColumnRef::qualified(RelationName::new(t), ColumnName::new(c));
        let u = |c: &str| ColumnRef::unqualified(ColumnName::new(c));
        let col = |t: &str, c: &str| BoundColumn {
            name: ColumnName::new(c),
            target: q(t, c),
            ty: SqlType::Int,
            numeric_typmod: None,
            merged: false,
        };
        let left = TableScope {
            origin: ScopeOrigin::Table,
            scope_name: TableName::public("a").qualifier(),
            columns: vec![col("a", "x"), col("a", "a_only")],
        };
        let right = TableScope {
            origin: ScopeOrigin::Table,
            scope_name: TableName::public("b").qualifier(),
            columns: vec![col("b", "x"), col("b", "b_only")],
        };
        let merged = vec![BoundColumn {
            name: ColumnName::new("x"),
            target: q("a", "x"),
            ty: SqlType::Int,
            numeric_typmod: None,
            merged: true,
        }];
        let scope =
            FromScope::from_table(left).extend_using(right, merged, Some(RelationName::new("j")));

        assert_eq!(scope.resolve_ref(u("x")), Ok(q("a", "x")));
        assert_eq!(scope.resolve_ref(u("a_only")), Ok(u("a_only")));
        assert_eq!(scope.resolve_ref(q("b", "x")), Ok(q("b", "x")));
        assert_eq!(scope.resolve_ref(q("j", "x")), Ok(q("a", "x")));
        assert_eq!(
            scope.resolve_ref(q("j", "a_only")),
            Err(IrError::UnknownColumn(q("j", "a_only")))
        );

        let extra = TableScope {
            origin: ScopeOrigin::Table,
            scope_name: TableName::public("c").qualifier(),
            columns: vec![col("c", "x")],
        };
        let after_on = scope.extend_on(extra);
        assert_eq!(after_on.resolve_ref(u("x")), Ok(u("x")));
        assert_eq!(after_on.resolve_ref(q("j", "x")), Ok(q("a", "x")));
        assert_eq!(
            resolve_unique_column(after_on.visible(), &ColumnName::new("x"), JoinSide::Left),
            Err(JoinUsingError::AmbiguousColumn {
                column: ColumnName::new("x"),
                side: JoinSide::Left,
            })
        );
    }

    #[test]
    fn lowers_using_star_order_chaining_and_alias() {
        let single = lower_ok("SELECT * FROM a INNER JOIN c USING (x, y)");
        assert_eq!(output_names(&single), vec!["x", "y", "a_only", "day", "z", "c_only"]);
        assert_eq!(
            format!("{}", single.plan),
            "Project [public.a.x AS x, public.a.y AS y, public.a.a_only AS a_only, public.a.day AS day, public.c.z AS z, public.c.c_only AS c_only]\n  \
             Join [INNER ON (public.a.x = public.c.x) AND (public.a.y = public.c.y)]\n    Scan public.a\n    Scan public.c"
        );

        let chained = lower_ok(
            "WITH b_clean AS (SELECT x, z, b_only FROM b), \
             c_clean AS (SELECT y, z, c_only FROM c) \
             SELECT * FROM a JOIN b_clean USING (x) JOIN c_clean USING (y, z)",
        );
        assert_eq!(
            output_names(&chained),
            vec!["y", "z", "x", "a_only", "day", "b_only", "c_only"]
        );

        let same_key =
            lower_ok("SELECT x, c_only FROM a LEFT JOIN b USING (x) LEFT OUTER JOIN c USING (x)");
        assert!(format!("{}", same_key.plan).contains("Join [LEFT ON public.a.x = public.c.x]"));

        let aliased =
            lower_ok("SELECT j.*, b.x AS bx FROM a LEFT JOIN b USING (x) AS j WHERE j.x > 0");
        assert_eq!(output_names(&aliased), vec!["x", "bx"]);
        assert!(format!("{}", aliased.plan).contains("Filter [public.a.x > 0]"));
    }

    #[test]
    fn resolves_using_columns_in_casts_aggregates_and_subsequent_on() {
        let noop_cast = lower_ok("SELECT day::date AS d FROM a JOIN d USING (day)");
        assert!(format!("{}", noop_cast.plan).contains("public.a.day AS d"));

        let bad_cast = lower_err("SELECT x::date AS d FROM a JOIN b USING (x)");
        let FrontendError::UnsupportedConstruct { construct, .. } = bad_cast else {
            panic!("expected UnsupportedConstruct, got {bad_cast:?}");
        };
        assert_eq!(construct, "cast of column `x` to DATE");

        let grouped = lower_ok(
            "SELECT a.x, j.x AS jx, COUNT(x) AS cx, COUNT(b.x) AS cbx, SUM(j.x) AS sx \
             FROM a LEFT JOIN b USING (x) AS j GROUP BY x",
        );
        assert!(format!("{}", grouped.plan).contains("group_by: public.a.x"));
        assert!(format!("{}", grouped.plan).contains("COUNT(public.a.x) AS cx"));
        assert!(format!("{}", grouped.plan).contains("COUNT(b.x) AS cbx"));
        assert!(format!("{}", grouped.plan).contains("SUM(public.a.x) AS sx"));

        let ungrouped_right =
            lower_err("SELECT b.x, COUNT(*) AS cnt FROM a JOIN b USING (x) GROUP BY x");
        assert!(matches!(ungrouped_right, FrontendError::UnsupportedConstruct { .. }));

        let dup_group =
            lower_err("SELECT x, COUNT(*) AS cnt FROM a JOIN b USING (x) GROUP BY x, a.x");
        assert!(matches!(
            dup_group,
            FrontendError::Ir { source: IrError::DuplicateColumnName(_), .. }
        ));

        let on_unambiguous = lower_ok("SELECT x, d.k FROM a JOIN b USING (x) JOIN d ON x = d.k");
        assert!(format!("{}", on_unambiguous.plan).contains("Join [INNER ON public.a.x = d.k]"));

        let on_ambiguous = lower_err("SELECT a.x FROM a JOIN b USING (x) JOIN c ON x = c.x");
        assert!(matches!(
            on_ambiguous,
            FrontendError::Ir { source: IrError::AmbiguousColumn(_), .. }
        ));

        let on_alias = lower_ok("SELECT j.x FROM a JOIN b USING (x) AS j JOIN c ON j.x = c.x");
        assert!(format!("{}", on_alias.plan).contains("Join [INNER ON public.a.x = c.x]"));
    }

    #[test]
    fn rejects_invalid_join_using_clauses() {
        let dup = lower_err("SELECT a.x FROM a JOIN b USING (x, x)");
        assert!(matches!(
            dup,
            FrontendError::InvalidJoinUsing { source: JoinUsingError::DuplicateColumn(_), .. }
        ));

        let missing_left = lower_err("SELECT a.x FROM a JOIN b USING (z)");
        assert!(matches!(
            missing_left,
            FrontendError::InvalidJoinUsing {
                source: JoinUsingError::MissingColumn { side: JoinSide::Left, .. },
                ..
            }
        ));

        let missing_right = lower_err("SELECT a.x FROM a JOIN b USING (y)");
        assert!(matches!(
            missing_right,
            FrontendError::InvalidJoinUsing {
                source: JoinUsingError::MissingColumn { side: JoinSide::Right, .. },
                ..
            }
        ));

        let ambiguous_left = lower_err("SELECT a.x FROM a JOIN b ON a.x = b.x JOIN c USING (x)");
        assert!(matches!(
            ambiguous_left,
            FrontendError::InvalidJoinUsing {
                source: JoinUsingError::AmbiguousColumn { side: JoinSide::Left, .. },
                ..
            }
        ));
    }

    #[test]
    fn rejects_using_type_mismatch_qualified_column_and_scope_errors() {
        let type_mismatch = lower_err("SELECT a.x FROM a JOIN b USING (day)");
        assert!(matches!(
            type_mismatch,
            FrontendError::Ir {
                source: IrError::TypeMismatch {
                    expected: SqlType::Date,
                    actual: SqlType::Timestamp,
                    context: TypeContext::EqualityComparison,
                },
                ..
            }
        ));

        let qualified_col = lower_err("SELECT a.x FROM a JOIN b USING (a.x)");
        assert!(matches!(qualified_col, FrontendError::UnsupportedConstruct { .. }));

        let dup_alias = lower_err("SELECT a.x FROM a JOIN b USING (x) AS b");
        assert!(matches!(
            dup_alias,
            FrontendError::Ir { source: IrError::DuplicateTableScope(_), .. }
        ));

        let unknown_right = lower_err("SELECT a.x FROM a JOIN ghost USING (x)");
        assert!(matches!(
            unknown_right,
            FrontendError::Ir { source: IrError::UnknownTable(_), .. }
        ));
    }
}
