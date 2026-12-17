use std::collections::BTreeSet;

use sqlws_ir::{CellValue, ColumnName, IrError, Message, OutputColumn, Piece, Probe, TableName};

use crate::call::{Args, Call, Value};
use crate::example::{Example, int_table};
use crate::host::{HostError, TableRef};
use crate::law::{Law, LawDoc, LawError};
use crate::params::{Param, Params, SubjectFields};
use crate::shared::keys::{MISSING_KEY, missing};
use crate::shared::world::{World, WorldError, cells};
use crate::site::Site;

#[derive(Debug, Clone)]
pub(crate) struct ForeignKey {
    child_column: ColumnName,
    parent: TableRef,
    parent_table: TableName,
    parent_column: ColumnName,
}

#[must_use]
pub fn foreign_key(child: TableRef, from: ColumnName, parent: TableRef, to: ColumnName) -> Call {
    ForeignKey::call_on(Some(child))
        .with("child_column", Value::Column(from))
        .with_table("parent_table", "parent_schema", parent)
        .with("parent_column", Value::Column(to))
}

impl Law for ForeignKey {
    const DOC: LawDoc = LawDoc {
        name: "foreign_key",
        meaning: "Non-null `child_column` values must match a non-null `parent_column` value of the same type. `NULL` values satisfy the key; parent uniqueness is not implied.",
    };
    const PARAMS: Params = Params {
        positional: &[Param::Arrow(
            &Param::Column("child_column"),
            &Param::TableColumn {
                table: "parent_table",
                schema: "parent_schema",
                column: "parent_column",
            },
        )],
        options: &[],
        subject: SubjectFields::CHILD,
    };

    fn bind(args: &mut Args<'_>, site: &Site<'_>) -> Result<Self, LawError> {
        let child_column = args.column("child_column")?;
        let parent = args.table("parent_table", "parent_schema")?;
        let parent_column = args.column("parent_column")?;
        let child_type = site.subject.column_type(&child_column)?;
        let parent_rows = site.host.relation(&parent)?;
        let parent_table =
            parent_rows.table().cloned().ok_or_else(|| HostError::UnknownTable(parent.clone()))?;
        let parent_type = parent_rows.column_type(&parent_column)?;
        if child_type != parent_type {
            return Err(
                IrError::ForeignKeyTypeMismatch { child: child_type, parent: parent_type }.into()
            );
        }
        Ok(Self { child_column, parent, parent_table, parent_column })
    }

    fn probes(&self, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
        let parent_rows = site.host.relation(&self.parent)?;
        let rows =
            missing(site.subject.clone(), &self.child_column, parent_rows, &self.parent_column)?;
        let says = Message(vec![
            Piece::Text(format!("{} = ", self.child_column)),
            Piece::Value(ColumnName::new(MISSING_KEY)),
            Piece::Text(format!(" has no row in {}.{}", self.parent_table, self.parent_column)),
        ]);
        Ok(vec![Probe { rows: rows.into_plan(), says }])
    }

    fn holds(&self, world: &World<'_>) -> Result<bool, WorldError> {
        let parent_rows = world.table(&self.parent_table)?;
        let parent_cells = cells(parent_rows, &self.parent_column)?.into_iter();
        let parent_keys: BTreeSet<&CellValue> =
            parent_cells.filter(|cell| !cell.is_null()).collect();
        let child_cells = cells(world.subject(), &self.child_column)?.into_iter();
        Ok(child_cells.filter(|cell| !cell.is_null()).all(|cell| parent_keys.contains(cell)))
    }

    fn candidates(site: &Site<'_>) -> Vec<Call> {
        let parents = parent_columns(site);
        let children = site.subject.columns().columns.iter();
        let pairs = children.flat_map(|child| {
            let same_type = parents.iter().filter(|(_, parent)| parent.ty.sql == child.ty.sql);
            same_type.map(|(table, parent)| candidate(&child.name, table, &parent.name))
        });
        pairs.collect()
    }

    fn examples() -> Vec<Example> {
        vec![
            example("empty_child", &[], &[[Some(1)]], true),
            example("empty_parent", &[[Some(1)]], &[], false),
            example("null_child_key", &[[None]], &[], true),
            example("null_parent_key", &[[Some(1)]], &[[None]], false),
            example("duplicate_children", &[[Some(1)], [Some(1)]], &[[Some(1)]], true),
            example("duplicate_parents", &[[Some(1)]], &[[Some(1)], [Some(1)]], true),
            example("missing_parent", &[[Some(1)], [Some(2)]], &[[Some(1)]], false),
        ]
    }
}

fn parent_columns(site: &Site<'_>) -> Vec<(TableName, OutputColumn)> {
    let parents =
        site.relations().into_iter().filter(|(table, _)| site.subject.table() != Some(table));
    let columns = parents.flat_map(|(table, rows)| {
        rows.columns().columns.clone().into_iter().map(move |column| (table.clone(), column))
    });
    columns.collect()
}

fn candidate(child: &ColumnName, parent: &TableName, column: &ColumnName) -> Call {
    ForeignKey::call()
        .with("child_column", Value::Column(child.clone()))
        .with("parent_table", Value::Table(parent.name().clone()))
        .with("parent_schema", Value::Schema(parent.schema().clone()))
        .with("parent_column", Value::Column(column.clone()))
}

fn example(
    name: &'static str,
    child: &[[Option<i128>; 1]],
    parent: &[[Option<i128>; 1]],
    holds: bool,
) -> Example {
    let child = int_table("child", ["parent_id"], child);
    let parent = int_table("parent", ["id"], parent);
    Example {
        name,
        subject: child.name.clone(),
        tables: vec![child, parent],
        query: None,
        call: ForeignKey::call()
            .with("child_column", Value::column("parent_id"))
            .with("parent_table", Value::table("parent"))
            .with("parent_column", Value::column("id")),
        holds,
    }
}
