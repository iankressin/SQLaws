use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ls_types::{
    DidChangeTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    PublishDiagnosticsParams, Uri,
};
use thiserror::Error;

use crate::diagnostics::{Analysis, analyze};
use crate::schema::{Initialization, Schemas, Workspace, file_path};

const DEBOUNCE: Duration = Duration::from_millis(150);
const SCHEMA_POLL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Revision(u64);

#[derive(Debug, Error)]
#[error("document revisions exhausted")]
pub(crate) struct RevisionExhausted;

impl Revision {
    fn advance(&mut self) -> Result<(), RevisionExhausted> {
        self.0 = self.0.checked_add(1).ok_or(RevisionExhausted)?;
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct Document {
    pub(crate) text: String,
    pub(crate) version: i32,
    pub(crate) revision: Revision,
    pub(crate) saved_revision: Option<Revision>,
    pub(crate) analysis: Analysis,
    pub(crate) schema_path: Option<PathBuf>,
    pub(crate) schema_revision: Revision,
    query: Option<PathBuf>,
    deadline: Option<Instant>,
}

impl Document {
    fn due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| deadline <= now)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Session {
    pub(crate) documents: BTreeMap<Uri, Document>,
    last_revision: Revision,
    workspace: Workspace,
    schemas: Schemas,
    next_poll: Option<Instant>,
}

impl Session {
    pub(crate) fn initialize(params: Initialization) -> Self {
        Self { workspace: Workspace::new(params), ..Self::default() }
    }

    pub(crate) fn open(
        &mut self,
        params: DidOpenTextDocumentParams,
        now: Instant,
    ) -> Result<(), RevisionExhausted> {
        let item = params.text_document;
        self.replace(item.uri, item.version, item.text, now)
    }

    pub(crate) fn change(
        &mut self,
        params: DidChangeTextDocumentParams,
        now: Instant,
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
        self.replace(item.uri, item.version, last.text, now)
    }

    fn replace(
        &mut self,
        uri: Uri,
        version: i32,
        text: String,
        now: Instant,
    ) -> Result<(), RevisionExhausted> {
        self.last_revision.advance()?;
        let analysis = Analysis::scan(&text);
        let query = analysis.first_marker().and_then(|_| file_path(&uri));
        let previous = self.documents.remove(&uri);
        let clear =
            previous.as_ref().is_some_and(|old| old.query.is_some() || old.deadline.is_some());
        let deadline = (query.is_some() || clear).then(|| now + DEBOUNCE);
        let schema_revision = previous.as_ref().map(|old| old.schema_revision).unwrap_or_default();
        let mut schema_path = None;
        if query.is_some() {
            self.next_poll.get_or_insert(now + SCHEMA_POLL);
            schema_path = previous.and_then(|old| old.schema_path);
        }
        let document = Document {
            text,
            version,
            revision: self.last_revision,
            saved_revision: None,
            analysis,
            query,
            deadline,
            schema_revision,
            schema_path,
        };
        self.documents.insert(uri, document);
        Ok(())
    }

    pub(crate) fn save(&mut self, params: DidSaveTextDocumentParams, now: Instant) {
        let Some(document) = self.documents.get_mut(&params.text_document.uri) else { return };
        if params.text.is_none_or(|text| text == document.text) {
            document.saved_revision = Some(document.revision);
            if document.query.is_some() || document.deadline.is_some() {
                document.deadline = Some(now);
            }
        }
    }

    pub(crate) fn close(&mut self, uri: &Uri) -> Option<Document> {
        self.documents.remove(uri)
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.documents.values().filter_map(|doc| doc.deadline).chain(self.next_poll).min()
    }

    pub(crate) fn tick(
        &mut self,
        now: Instant,
    ) -> Result<Vec<PublishDiagnosticsParams>, RevisionExhausted> {
        let poll = self.next_poll.is_some_and(|deadline| deadline <= now);
        self.refresh_schemas(now, poll)?;
        let mut updates = Vec::new();
        for (uri, doc) in &mut self.documents {
            if !doc.due(now) {
                continue;
            }
            doc.deadline = None;
            if let Some(schema) = doc.schema_path.as_deref().and_then(|path| self.schemas.get(path))
            {
                doc.analysis = analyze(&doc.text, schema);
            }
            updates.push(PublishDiagnosticsParams::new(
                uri.clone(),
                doc.analysis.diagnostics.clone(),
                Some(doc.version),
            ));
        }
        Ok(updates)
    }

    fn selected_schemas(&self, now: Instant, poll: bool) -> BTreeMap<Uri, PathBuf> {
        let mut pending = Vec::new();
        let mut peers = BTreeMap::<_, Vec<_>>::new();
        for (uri, doc) in &self.documents {
            let Some(query) = &doc.query else { continue };
            if poll || doc.due(now) {
                pending.push((uri, query));
            } else if let Some(path) = &doc.schema_path {
                peers.entry(path).or_default().push((uri, query));
            }
        }
        let mut selected = BTreeMap::new();
        while let Some((uri, query)) = pending.pop() {
            let path = self.workspace.schema_for(query);
            if let Some(shared) = peers.remove(&path) {
                pending.extend(shared);
            }
            selected.insert(uri.clone(), path);
        }
        selected
    }

    fn refresh_schemas(&mut self, now: Instant, poll: bool) -> Result<(), RevisionExhausted> {
        let selected = self.selected_schemas(now, poll);
        if poll {
            self.next_poll = (!selected.is_empty()).then(|| now + SCHEMA_POLL);
        }
        let paths = selected.values().map(PathBuf::as_path).collect();
        let changed = self.schemas.refresh(paths, poll);
        for (uri, path) in selected {
            let Some(doc) = self.documents.get_mut(&uri) else { continue };
            if doc.schema_path.as_ref() != Some(&path) || changed.contains(&path) {
                doc.schema_path = Some(path);
                doc.schema_revision.advance()?;
                doc.deadline.get_or_insert(now);
            }
        }
        Ok(())
    }
}
