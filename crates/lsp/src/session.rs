use std::collections::BTreeMap;

use ls_types::{
    DidChangeTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams, Uri,
};
use thiserror::Error;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Revision(u64);

#[derive(Debug, Error)]
#[error("document revisions exhausted")]
pub(crate) struct RevisionExhausted;

#[derive(Debug)]
pub(crate) struct Document {
    pub(crate) text: String,
    pub(crate) version: i32,
    pub(crate) revision: Revision,
    pub(crate) saved_revision: Option<Revision>,
}

#[derive(Debug, Default)]
pub(crate) struct Session {
    pub(crate) documents: BTreeMap<Uri, Document>,
    last_revision: Revision,
}

impl Session {
    pub(crate) fn open(
        &mut self,
        params: DidOpenTextDocumentParams,
    ) -> Result<(), RevisionExhausted> {
        let item = params.text_document;
        self.replace(item.uri, item.version, item.text)
    }

    pub(crate) fn change(
        &mut self,
        params: DidChangeTextDocumentParams,
    ) -> Result<(), RevisionExhausted> {
        let item = params.text_document;
        let Some(current) = self.documents.get(&item.uri) else { return Ok(()) };
        if item.version <= current.version {
            return Ok(());
        }
        let mut changes = params.content_changes;
        if changes.iter().any(|change| change.range.is_some() || change.range_length.is_some()) {
            return Ok(());
        }
        let Some(last) = changes.pop() else { return Ok(()) };
        self.replace(item.uri, item.version, last.text)
    }

    fn replace(&mut self, uri: Uri, version: i32, text: String) -> Result<(), RevisionExhausted> {
        self.last_revision =
            Revision(self.last_revision.0.checked_add(1).ok_or(RevisionExhausted)?);
        let document =
            Document { text, version, revision: self.last_revision, saved_revision: None };
        self.documents.insert(uri, document);
        Ok(())
    }

    pub(crate) fn save(&mut self, params: DidSaveTextDocumentParams) {
        let Some(document) = self.documents.get_mut(&params.text_document.uri) else { return };
        if params.text.is_none_or(|text| text == document.text) {
            document.saved_revision = Some(document.revision);
        }
    }

    pub(crate) fn close(&mut self, uri: &Uri) -> Option<Document> {
        self.documents.remove(uri)
    }
}
