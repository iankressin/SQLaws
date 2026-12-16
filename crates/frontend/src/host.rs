use sqlws_ir::Catalog;
use sqlws_laws::{Host, HostError, Relation, TableRef};

use crate::temporal::SessionSettings;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionHost<'c> {
    pub(crate) catalog: &'c Catalog,
    pub(crate) session: &'c SessionSettings,
}

impl Host for SessionHost<'_> {
    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
        let table = self.session.resolve_table(self.catalog, &name.qualifier())?;
        Ok(Relation::from_table(self.catalog, &table)?)
    }
}
