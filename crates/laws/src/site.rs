use sqlws_ir::TableName;

use crate::host::{Host, TableRef};
use crate::params::Form;
use crate::relation::Relation;

#[derive(Debug, Clone, Copy)]
pub struct Site<'a> {
    pub subject: &'a Relation<'a>,
    pub host: &'a dyn Host,
    pub form: Form,
}

impl<'a> Site<'a> {
    pub(crate) fn tables(&self) -> Vec<TableName> {
        self.subject.catalog().tables.keys().cloned().collect()
    }

    /// Every catalog table the host resolves, with its rows.
    pub(crate) fn relations(&self) -> Vec<(TableName, Relation<'a>)> {
        let resolve = |table: TableName| {
            let rows = self.host.relation(&TableRef::of(&table)).ok()?;
            Some((table, rows))
        };
        self.tables().into_iter().filter_map(resolve).collect()
    }
}
