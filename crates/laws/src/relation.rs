use sqlws_ir::{
    AggOp, AggregateExpression, Catalog, ColumnName, ColumnRef, IrError, JoinKind, OutputColumn,
    OutputSchema, ProjectionItem, RelationName, RelationalExpression, ScalarExpression, SqlType,
    TableName, validate_plan,
};

use crate::shared::logic::TwoValued;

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
        Ok(self.output_column(name)?.ty)
    }

    #[must_use]
    pub fn fresh_name(&self, wanted: &str) -> ColumnName {
        let mut name = ColumnName::new(wanted);
        let mut suffix: u64 = 0;
        while self.has_column(&name) {
            suffix = suffix.saturating_add(1);
            name = ColumnName::new(format!("{wanted}_{suffix}"));
        }
        name
    }

    /// # Errors
    /// Returns [`IrError`] when the filtered plan fails validation.
    pub fn filter(self, keep: TwoValued) -> Result<Self, IrError> {
        let predicate = keep.into_expression();
        Self::from_plan(
            self.catalog,
            RelationalExpression::Filter { input: Box::new(self.plan), predicate },
        )
    }

    /// # Errors
    /// Returns [`IrError`] when the projected plan fails validation.
    pub fn project(self, items: Vec<(ScalarExpression, ColumnName)>) -> Result<Self, IrError> {
        let items = items.into_iter().map(|(expr, alias)| ProjectionItem { expr, alias }).collect();
        Self::from_plan(
            self.catalog,
            RelationalExpression::Project { input: Box::new(self.plan), items },
        )
    }

    /// # Errors
    /// Returns [`IrError`] when a column is unknown or the plan fails validation.
    pub fn keep(self, columns: &[ColumnName]) -> Result<Self, IrError> {
        let items = columns
            .iter()
            .map(|name| Ok((self.col(name)?, name.clone())))
            .collect::<Result<Vec<_>, IrError>>()?;
        self.project(items)
    }

    /// # Errors
    /// Returns [`IrError`] when the grouped plan fails validation.
    pub fn group(
        self,
        keys: &[ColumnName],
        aggregates: Vec<(AggOp, ColumnName)>,
    ) -> Result<Self, IrError> {
        let group_by =
            keys.iter().map(|key| self.col_ref(key)).collect::<Result<Vec<_>, IrError>>()?;
        let aggregates =
            aggregates.into_iter().map(|(op, alias)| AggregateExpression { op, alias }).collect();
        Self::from_plan(
            self.catalog,
            RelationalExpression::Aggregate { input: Box::new(self.plan), group_by, aggregates },
        )
    }

    /// # Errors
    /// Returns [`IrError`] when the joined plan fails validation.
    pub fn join(self, kind: JoinKind, right: Relation<'c>, on: TwoValued) -> Result<Self, IrError> {
        Self::from_plan(
            self.catalog,
            RelationalExpression::Join {
                kind,
                left: Box::new(self.plan),
                right: Box::new(right.plan),
                on: on.into_expression(),
            },
        )
    }

    /// # Errors
    /// Returns [`IrError`] when the renamed plan fails validation.
    pub fn rename(self, alias: &RelationName) -> Result<Self, IrError> {
        Self::from_plan(
            self.catalog,
            RelationalExpression::Rename { input: Box::new(self.plan), alias: alias.clone() },
        )
    }

    fn has_column(&self, name: &ColumnName) -> bool {
        self.columns.columns.iter().any(|column| &column.name == name)
    }

    fn output_column(&self, name: &ColumnName) -> Result<&OutputColumn, IrError> {
        let mut matches = self.columns.columns.iter().filter(|column| &column.name == name);
        let Some(first) = matches.next() else {
            return Err(IrError::UnknownColumn(self.unknown_column(name)));
        };
        if matches.next().is_some() {
            return Err(IrError::AmbiguousColumn(name.clone()));
        }
        Ok(first)
    }

    fn unknown_column(&self, name: &ColumnName) -> ColumnRef {
        match &self.table {
            Some(table) => ColumnRef::qualified(table.qualifier(), name.clone()),
            None => ColumnRef::unqualified(name.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{
        AggOp, Catalog, ColumnName, ColumnRef, IrError, JoinKind, OutputColumn, RelationName,
        RelationalExpression, SqlType, TableName,
    };

    use super::Relation;
    use crate::shared::logic::{always, is_null};
    use crate::testing::public_catalog;

    fn catalog() -> Catalog {
        public_catalog(&[
            ("t", &[("a", SqlType::Int), ("b", SqlType::Int)]),
            ("u", &[("a", SqlType::Int)]),
        ])
    }

    fn name(text: &str) -> ColumnName {
        ColumnName::new(text)
    }

    fn scan<'c>(catalog: &'c Catalog, table: &str) -> Relation<'c> {
        Relation::from_table(catalog, &TableName::public(table)).unwrap()
    }

    fn names(relation: &Relation<'_>) -> Vec<ColumnName> {
        relation.columns().columns.iter().map(|column| column.name.clone()).collect()
    }

    #[test]
    fn relation_constructors() {
        let catalog = catalog();
        let scan_of_t = RelationalExpression::Scan { table: TableName::public("t"), alias: None };

        let t = scan(&catalog, "t");
        let from_plan = Relation::from_plan(&catalog, scan_of_t.clone()).unwrap();
        let unknown = Relation::from_table(&catalog, &TableName::public("nope"));

        assert_eq!(t.plan(), &scan_of_t);
        assert_eq!(names(&t), [name("a"), name("b")]);
        assert_eq!(t.table(), Some(&TableName::public("t")));
        assert_eq!(from_plan.table(), None);
        assert_eq!(from_plan.columns(), t.columns());
        assert_eq!(
            unknown.err(),
            Some(IrError::UnknownTable(TableName::public("nope").qualifier()))
        );
    }

    #[test]
    fn builders_carry_the_output_columns() {
        let catalog = catalog();
        let r = scan(&catalog, "t");
        let a = r.col(&name("a")).unwrap();

        let filtered = r.clone().filter(is_null(a.clone())).unwrap();
        let projected = r.clone().project(vec![(a, name("k"))]).unwrap();
        let grouped = r.clone().group(&[name("a")], vec![(AggOp::count_star(), name("copies"))]);
        let grouped = grouped.unwrap();

        assert_eq!(filtered.columns(), r.columns());
        assert_eq!(filtered.table(), None);
        assert_eq!(
            projected.columns().columns,
            [OutputColumn {
                qualifier: None,
                name: name("k"),
                ty: SqlType::Int,
                nullable: true,
                numeric_typmod: None
            }]
        );
        assert_eq!(projected.table(), None);
        assert_eq!(names(&grouped), [name("a"), name("copies")]);
        assert_eq!(grouped.column_type(&name("copies")), Ok(SqlType::Int));
        assert!(!grouped.columns().columns[1].nullable);
        assert_eq!(grouped.table(), None);
    }

    #[test]
    fn keep_rejects_an_unknown_column() {
        let catalog = catalog();
        let t = scan(&catalog, "t");
        let derived = Relation::from_plan(&catalog, t.plan().clone()).unwrap();

        let kept = t.clone().keep(&[name("b"), name("a")]).unwrap();
        let unknown = t.keep(&[name("a"), name("zz")]).unwrap_err();
        let unknown_in_a_plan = derived.keep(&[name("zz")]).unwrap_err();

        assert_eq!(names(&kept), [name("b"), name("a")]);
        assert!(matches!(unknown, IrError::UnknownColumn(_)));
        assert_eq!(unknown.to_string(), "unknown column `public.t.zz`");
        assert_eq!(unknown_in_a_plan.to_string(), "unknown column `zz`");
    }

    #[test]
    fn join_needs_renamed_sides() {
        let catalog = catalog();
        let t = scan(&catalog, "t");

        let same_scope = t.clone().join(JoinKind::Inner, t.clone(), always());
        let left = t.clone().rename(&RelationName::new("l")).unwrap();
        let right = t.rename(&RelationName::new("r")).unwrap();
        let left_b = left.col_ref(&name("b")).unwrap();
        let joined = left.join(JoinKind::Inner, right, always());

        assert!(matches!(same_scope, Err(IrError::DuplicateTableScope(_))));
        assert_eq!(left_b, ColumnRef::qualified(RelationName::new("l"), name("b")));
        assert_eq!(names(&joined.unwrap()), [name("a"), name("b"), name("a"), name("b")]);
    }

    #[test]
    fn col_reports_an_ambiguous_column() {
        let catalog = catalog();
        let joined = scan(&catalog, "t").join(JoinKind::Inner, scan(&catalog, "u"), always());
        let joined = joined.unwrap();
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
        let r = scan(&catalog, "t");
        let (a, b) = (r.col(&name("a")).unwrap(), r.col(&name("b")).unwrap());

        let crowded = r.clone().project(vec![(a, name("a")), (b, name("a_1"))]).unwrap();

        assert_eq!(r.fresh_name("a"), name("a_1"));
        assert_eq!(r.fresh_name("copies"), name("copies"));
        assert_eq!(crowded.fresh_name("a"), name("a_2"));
    }
}
