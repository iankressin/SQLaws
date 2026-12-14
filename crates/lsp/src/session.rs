use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use ls_types::{
    DiagnosticSeverity, DidChangeTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, MarkupKind, PublishDiagnosticsParams, Uri,
};
use thiserror::Error;

use crate::check::{CheckError, CheckJob, Checks};
use crate::diagnostics::{Analysis, analyze};
use crate::report::FileReport;
use crate::results;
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
    pub(crate) markdown: bool,
    pub(crate) version: i32,
    pub(crate) revision: Revision,
    pub(crate) saved_revision: Option<Revision>,
    pub(crate) analysis: Analysis,
    pub(crate) schema_path: Option<PathBuf>,
    pub(crate) schema_revision: Revision,
    pub(crate) report: Option<FileReport>,
    pending_query: Option<String>,
    query: Option<PathBuf>,
    deadline: Option<Instant>,
}

impl Document {
    pub(crate) fn annotated(&self) -> bool {
        self.query.is_some()
    }

    fn due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| deadline <= now)
    }

    fn diagnostics(&self, uri: &Uri) -> PublishDiagnosticsParams {
        let mut diagnostics = self.analysis.diagnostics.clone();
        diagnostics.extend(results::violations(self));
        PublishDiagnosticsParams::new(uri.clone(), diagnostics, Some(self.version))
    }

    fn matches(&self, job: &CheckJob, schemas: &Schemas) -> bool {
        self.revision == job.revision
            && self.schema_revision == job.schema_revision
            && self.schema_path.as_ref() == Some(&job.schema_path)
            && self.query.as_ref() == Some(&job.query_path)
            && schemas.contents(&job.schema_path) == Some(job.schema.as_slice())
            && fs::read_to_string(&job.query_path).is_ok_and(|query| query == job.query)
    }
}

fn same_text(a: &str, b: &str) -> bool {
    let normalize = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n");
    a == b || normalize(a) == normalize(b)
}

#[derive(Debug, Default)]
pub(crate) struct Session {
    pub(crate) documents: BTreeMap<Uri, Document>,
    pub(crate) snippets: bool,
    markdown: bool,
    hinted: Option<BTreeSet<Uri>>,
    checks: Checks,
    last_revision: Revision,
    workspace: Workspace,
    schemas: Schemas,
    next_poll: Option<Instant>,
}

impl Session {
    pub(crate) fn initialize(init: Initialization) -> Self {
        let capabilities = &init.params.capabilities;
        let text = capabilities.text_document.as_ref();
        let snippets = text
            .and_then(|text| text.completion.as_ref())
            .and_then(|completion| completion.completion_item.as_ref())
            .and_then(|item| item.snippet_support)
            == Some(true);
        let markdown = text
            .and_then(|text| text.hover.as_ref())
            .and_then(|hover| hover.content_format.as_ref()?.first())
            == Some(&MarkupKind::Markdown);
        let refresh = capabilities
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.inlay_hint.as_ref())
            .and_then(|hints| hints.refresh_support)
            == Some(true);
        Self {
            workspace: Workspace::new(init),
            snippets,
            markdown,
            hinted: refresh.then(BTreeSet::new),
            ..Self::default()
        }
    }

    pub(crate) fn hint_refresh(&mut self, uri: &Uri) -> Result<Option<String>, RevisionExhausted> {
        let Some(hinted) = &mut self.hinted else { return Ok(None) };
        let changed = if self.documents.get(uri).is_some_and(results::has_hints) {
            hinted.insert(uri.clone())
        } else {
            hinted.remove(uri)
        };
        if !changed {
            return Ok(None);
        }
        self.last_revision.advance()?;
        Ok(Some(format!("inlay-{}", self.last_revision.0)))
    }

    pub(crate) fn open(
        &mut self,
        params: DidOpenTextDocumentParams,
        now: Instant,
    ) -> Result<Option<PublishDiagnosticsParams>, RevisionExhausted> {
        let item = params.text_document;
        self.replace(item.uri, item.version, item.text, now)
    }

    pub(crate) fn change(
        &mut self,
        params: DidChangeTextDocumentParams,
        now: Instant,
    ) -> Result<Option<PublishDiagnosticsParams>, RevisionExhausted> {
        let item = params.text_document;
        let Some(current) = self.documents.get(&item.uri) else { return Ok(None) };
        if item.version <= current.version {
            return Ok(None);
        }
        let mut changes = params.content_changes;
        if changes.iter().any(|change| change.range.is_some() || change.range_length.is_some()) {
            return Ok(None);
        }
        let Some(last) = changes.pop() else { return Ok(None) };
        self.replace(item.uri, item.version, last.text, now)
    }

    fn replace(
        &mut self,
        uri: Uri,
        version: i32,
        text: String,
        now: Instant,
    ) -> Result<Option<PublishDiagnosticsParams>, RevisionExhausted> {
        self.last_revision.advance()?;
        let analysis = Analysis::scan(&text);
        let query = analysis.first_marker().and_then(|_| file_path(&uri));
        let previous = self.close(&uri);
        let had_results = previous.as_ref().is_some_and(|old| {
            old.report.is_some()
                || old
                    .analysis
                    .diagnostics
                    .iter()
                    .any(|issue| issue.severity == Some(DiagnosticSeverity::WARNING))
        });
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
            markdown: self.markdown,
            version,
            revision: self.last_revision,
            saved_revision: None,
            analysis,
            query,
            deadline,
            schema_revision,
            schema_path,
            report: None,
            pending_query: None,
        };
        let update = had_results.then(|| document.diagnostics(&uri));
        self.documents.insert(uri, document);
        Ok(update)
    }

    pub(crate) fn save(&mut self, params: DidSaveTextDocumentParams, now: Instant) {
        let uri = params.text_document.uri;
        let Some(doc) = self.documents.get_mut(&uri) else { return };
        if params.text.is_some_and(|text| !same_text(&text, &doc.text)) {
            self.checks.cancel(&uri);
            doc.report = None;
            doc.pending_query = None;
            doc.saved_revision = None;
            if doc.query.is_some() {
                doc.deadline = Some(now);
            }
            return;
        }
        doc.saved_revision = Some(doc.revision);
        let _ = self.request_check(&uri, now);
    }

    pub(crate) fn request_check(&mut self, uri: &Uri, now: Instant) -> Result<(), CheckError> {
        let doc = self.documents.get_mut(uri).ok_or(CheckError::Unsaved)?;
        self.checks.cancel(uri);
        doc.report = None;
        doc.pending_query = None;
        if doc.query.is_some() || doc.deadline.is_some() {
            doc.deadline = Some(now);
        }
        let path = doc.query.as_ref().ok_or(CheckError::Unsaved)?;
        let query = fs::read_to_string(path).map_err(|_| CheckError::Unsaved)?;
        if !same_text(&query, &doc.text) {
            return Err(CheckError::Unsaved);
        }
        doc.pending_query = Some(query);
        Ok(())
    }

    pub(crate) fn close(&mut self, uri: &Uri) -> Option<Document> {
        self.checks.cancel(uri);
        self.documents.remove(uri)
    }

    pub(crate) fn shutdown(&mut self) {
        self.checks.shutdown();
        self.documents.clear();
        self.next_poll = None;
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.documents.values().filter_map(|doc| doc.deadline).chain(self.next_poll).min()
    }

    pub(crate) fn tick(
        &mut self,
        now: Instant,
    ) -> Result<Vec<PublishDiagnosticsParams>, RevisionExhausted> {
        let poll = self.next_poll.is_some_and(|deadline| deadline <= now);
        self.refresh_schemas(now, poll, None)?;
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
            if let (Some(query), Some(input), Some(query_path), Some(schema_path)) =
                (doc.pending_query.take(), &doc.analysis.check_input, &doc.query, &doc.schema_path)
                && let Some(schema) = self.schemas.contents(schema_path)
                && doc.analysis.diagnostics.is_empty()
            {
                self.last_revision.advance()?;
                self.checks.enqueue(CheckJob {
                    id: self.last_revision,
                    uri: uri.clone(),
                    revision: doc.revision,
                    schema_revision: doc.schema_revision,
                    query_path: query_path.clone(),
                    schema_path: schema_path.clone(),
                    sqlws_path: self.workspace.sqlws_path().map(Path::to_owned),
                    query,
                    schema: schema.to_vec(),
                    input: input.clone(),
                });
            }
            updates.push(doc.diagnostics(uri));
        }
        Ok(updates)
    }

    pub(crate) fn next_check(
        &mut self,
        now: Instant,
    ) -> Result<Option<(CheckJob, Receiver<()>)>, RevisionExhausted> {
        while let Some((job, cancel)) = self.checks.next() {
            if self.matching_document(&job, now)?.is_some() {
                return Ok(Some((job, cancel)));
            }
            self.checks.finish(&job);
        }
        Ok(None)
    }

    fn matching_document(
        &mut self,
        job: &CheckJob,
        now: Instant,
    ) -> Result<Option<&mut Document>, RevisionExhausted> {
        self.refresh_schemas(now, false, Some(&job.uri))?;
        Ok(self.documents.get_mut(&job.uri).filter(|doc| doc.matches(job, &self.schemas)))
    }

    pub(crate) fn finish(
        &mut self,
        job: &CheckJob,
        result: Result<FileReport, CheckError>,
        now: Instant,
    ) -> Result<Option<PublishDiagnosticsParams>, RevisionExhausted> {
        if !self.checks.finish(job) || matches!(result, Err(CheckError::Cancelled)) {
            return Ok(None);
        }
        let Some(doc) = self.matching_document(job, now)? else { return Ok(None) };
        match result {
            Ok(report) => doc.report = Some(report),
            Err(error) => {
                doc.report = None;
                doc.analysis.issue(
                    &doc.text,
                    doc.analysis.first_marker(),
                    DiagnosticSeverity::WARNING,
                    error.warning(job),
                );
            }
        }
        Ok(Some(doc.diagnostics(&job.uri)))
    }

    fn selected_schemas(
        &self,
        now: Instant,
        poll: bool,
        checking: Option<&Uri>,
    ) -> BTreeMap<Uri, PathBuf> {
        let mut pending = Vec::new();
        let mut peers = BTreeMap::<_, Vec<_>>::new();
        for (uri, doc) in &self.documents {
            let Some(query) = &doc.query else { continue };
            if poll || doc.due(now) || checking == Some(uri) {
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

    fn refresh_schemas(
        &mut self,
        now: Instant,
        poll: bool,
        checking: Option<&Uri>,
    ) -> Result<(), RevisionExhausted> {
        let selected = self.selected_schemas(now, poll, checking);
        if poll {
            self.next_poll = (!selected.is_empty()).then(|| now + SCHEMA_POLL);
        }
        let paths = selected.values().map(PathBuf::as_path).collect();
        let changed = self.schemas.refresh(paths, poll);
        for (uri, path) in selected {
            let Some(doc) = self.documents.get_mut(&uri) else { continue };
            if doc.schema_path.as_ref() != Some(&path) || changed.contains(&path) {
                self.checks.cancel(&uri);
                doc.report = None;
                doc.schema_path = Some(path);
                doc.schema_revision.advance()?;
                doc.deadline.get_or_insert(now);
            }
        }
        Ok(())
    }
}
