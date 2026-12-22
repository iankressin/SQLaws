use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ls_types::{
    Diagnostic, DiagnosticSeverity, DidChangeTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, MarkupKind, PublishDiagnosticsParams, Uri,
};
use lsp_server::{ErrorCode, RequestId, Response};
use thiserror::Error;

use crate::check::{CheckError, CheckJob, Checks, References};
use crate::diagnostics::{Analysis, analyze};
use crate::report::FileReport;
use crate::results;
use crate::schema::{
    Initialization, SchemaFiles, Schemas, Workspace, file_path, read_query, read_schemas,
};

const DEBOUNCE: Duration = Duration::from_millis(150);
const SCHEMA_POLL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Revision(u64);

#[derive(Debug, Error)]
#[error("document revisions exhausted")]
pub(crate) struct RevisionExhausted;

pub(crate) type Update = Result<Option<PublishDiagnosticsParams>, RevisionExhausted>;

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
    pub(crate) analysis: Analysis,
    pub(crate) schema_path: Option<PathBuf>,
    pub(crate) schema_revision: Revision,
    pub(crate) report: Option<FileReport>,
    pending: Option<(Revision, Trigger)>,
    query: Option<PathBuf>,
    deadline: Option<Instant>,
}

impl Document {
    pub(crate) fn annotated(&self) -> bool {
        self.query.is_some() && self.analysis.first_marker().is_some()
    }

    fn due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| deadline <= now)
    }

    fn refresh_analysis(&mut self, schemas: &Schemas) -> bool {
        let Some(schema) = self.schema_path.as_deref().and_then(|path| schemas.get(path)) else {
            return true;
        };
        let analysis = analyze(&self.text, schema, &self.analysis.references);
        if analysis.references.pending() {
            self.analysis.references = analysis.references;
            return false;
        }
        self.analysis = analysis;
        true
    }

    fn cancel_pending(&mut self, responses: &mut Vec<Response>) {
        if let Some((_, trigger)) = self.pending.take() {
            trigger.respond(responses, Some(&CheckError::Cancelled));
        }
    }

    fn diagnostics(&self, uri: &Uri) -> PublishDiagnosticsParams {
        let mut diagnostics = self.analysis.diagnostics.clone();
        diagnostics.extend(results::violations(self));
        PublishDiagnosticsParams::new(uri.clone(), diagnostics, Some(self.version))
    }

    fn pending_job(
        &mut self,
        uri: &Uri,
        inputs: &mut Inputs,
        schemas: &Schemas,
        responses: &mut Vec<Response>,
    ) -> Option<CheckJob> {
        let (id, trigger) = self.pending.take()?;
        let query = saved_query(self, &trigger, inputs.queries.remove(uri));
        trigger.respond(responses, query.as_ref().err());
        let query = query.ok()?;
        if !self.analysis.diagnostics.is_empty() {
            return None;
        }
        let schema_path = self.schema_path.as_ref()?;
        Some(CheckJob {
            id,
            uri: uri.clone(),
            revision: self.revision,
            schema_revision: self.schema_revision,
            query_path: self.query.clone()?,
            schema_path: schema_path.clone(),
            sqlws_path: inputs.sqlws_path.clone(),
            query,
            schema: schemas.contents(schema_path)?.to_vec(),
            references: self.analysis.references.clone(),
            input: self.analysis.check_input.clone()?,
        })
    }

    fn matches(&self, job: &CheckJob, schemas: &Schemas, query: Option<&str>) -> bool {
        self.revision == job.revision
            && self.schema_revision == job.schema_revision
            && self.schema_path.as_ref() == Some(&job.schema_path)
            && self.query.as_ref() == Some(&job.query_path)
            && schemas.contents(&job.schema_path) == Some(job.schema.as_slice())
            && query == Some(job.query.as_str())
    }
}

fn same_text(a: &str, b: &str) -> bool {
    let normalize = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n");
    a == b || normalize(a) == normalize(b)
}

#[derive(Debug)]
pub(crate) enum Trigger {
    Save,
    Mismatch,
    Command(RequestId),
}

impl Trigger {
    fn respond(self, responses: &mut Vec<Response>, error: Option<&CheckError>) {
        let Self::Command(id) = self else { return };
        let code = ErrorCode::RequestFailed as i32;
        responses.push(match error {
            None => Response::new_ok(id, ()),
            Some(error) => Response::new_err(id, code, error.to_string()),
        });
    }
}

#[derive(Debug)]
pub(crate) struct ReadPlan {
    workspace: Workspace,
    pending: Vec<(Uri, PathBuf)>,
    peers: BTreeMap<PathBuf, Vec<(Uri, PathBuf)>>,
    queries: BTreeMap<Uri, (PathBuf, usize)>,
    references: BTreeMap<Uri, (PathBuf, References)>,
    cutoff: Revision,
    poll: bool,
    now: Instant,
}

#[derive(Debug)]
pub(crate) struct Inputs {
    selected: BTreeMap<Uri, PathBuf>,
    sqlws_path: Option<PathBuf>,
    schemas: SchemaFiles,
    queries: BTreeMap<Uri, Result<String, ErrorKind>>,
    changed_references: BTreeMap<Uri, References>,
    cutoff: Revision,
    poll: bool,
    now: Instant,
}

impl ReadPlan {
    pub(crate) fn read(mut self) -> Inputs {
        let mut selected = BTreeMap::new();
        while let Some((uri, query)) = self.pending.pop() {
            let path = self.workspace.schema_for(&query);
            if let Some(shared) = self.peers.remove(&path) {
                self.pending.extend(shared);
            }
            selected.insert(uri, path);
        }
        let schemas = read_schemas(selected.values().map(PathBuf::as_path).collect());
        let queries = self
            .queries
            .into_iter()
            .map(|(uri, (path, len))| (uri, read_query(&path, len)))
            .collect();
        let changed_references = self
            .references
            .into_iter()
            .filter(|(uri, _)| selected.contains_key(uri))
            .filter_map(|(uri, (directory, saved))| {
                saved.changes(&directory).map(|current| (uri, current))
            })
            .collect();
        Inputs {
            selected,
            schemas,
            queries,
            changed_references,
            sqlws_path: self.workspace.sqlws_path().map(Path::to_owned),
            cutoff: self.cutoff,
            poll: self.poll,
            now: self.now,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Session {
    pub(crate) documents: BTreeMap<Uri, Document>,
    pub(crate) snippets: bool,
    markdown: bool,
    hinted: Option<BTreeSet<Uri>>,
    pub(crate) checks: Checks,
    pub(crate) responses: Vec<Response>,
    last_revision: Revision,
    workspace: Workspace,
    schemas: Schemas,
    next_poll: Option<Instant>,
}

impl Session {
    pub(crate) fn initialize(init: Initialization) -> Self {
        let capabilities = &init.params.capabilities;
        let text = capabilities.text_document.as_ref();
        let item = text.and_then(|text| text.completion.as_ref()?.completion_item.as_ref());
        let snippets = item.and_then(|item| item.snippet_support) == Some(true);
        let format = text.and_then(|text| text.hover.as_ref()?.content_format.as_ref()?.first());
        let markdown = format == Some(&MarkupKind::Markdown);
        let workspace = capabilities.workspace.as_ref();
        let hints = workspace.and_then(|workspace| workspace.inlay_hint.as_ref());
        let refresh = hints.and_then(|hints| hints.refresh_support) == Some(true);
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

    pub(crate) fn open(&mut self, params: DidOpenTextDocumentParams, now: Instant) -> Update {
        let item = params.text_document;
        self.replace(item.uri, item.version, item.text, now)
    }

    pub(crate) fn change(&mut self, params: DidChangeTextDocumentParams, now: Instant) -> Update {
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

    fn replace(&mut self, uri: Uri, version: i32, text: String, now: Instant) -> Update {
        self.last_revision.advance()?;
        let previous = self.close(&uri);
        let cached = previous
            .as_ref()
            .and_then(|old| old.schema_path.as_deref())
            .and_then(|path| self.schemas.get(path));
        let analysis = cached.map_or_else(
            || Analysis::scan(&text),
            |schema| Analysis::scan_with_dialect(&text, schema.dialect()),
        );
        let query = analysis.has_candidate(&text).then(|| file_path(&uri)).flatten();
        let is_warning = |issue: &Diagnostic| issue.severity == Some(DiagnosticSeverity::WARNING);
        let had_results = previous.as_ref().is_some_and(|old| {
            old.report.is_some() || old.analysis.diagnostics.iter().any(is_warning)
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
            analysis,
            query,
            deadline,
            schema_revision,
            schema_path,
            report: None,
            pending: None,
        };
        let update = had_results.then(|| document.diagnostics(&uri));
        self.documents.insert(uri, document);
        Ok(update)
    }

    pub(crate) fn save(
        &mut self,
        params: DidSaveTextDocumentParams,
        now: Instant,
    ) -> Result<(), RevisionExhausted> {
        let uri = params.text_document.uri;
        let Some(doc) = self.documents.get(&uri) else { return Ok(()) };
        let mismatch = params.text.is_some_and(|text| !same_text(&text, &doc.text));
        let trigger = if mismatch { Trigger::Mismatch } else { Trigger::Save };
        if let Some(path) = file_path(&uri) {
            self.reference_saved(&path, now)?;
        }
        self.request_check(&uri, trigger, now)
    }

    fn reference_saved(&mut self, path: &Path, now: Instant) -> Result<(), RevisionExhausted> {
        for (uri, doc) in &mut self.documents {
            let Some(directory) = doc.query.as_deref().and_then(Path::parent) else { continue };
            if doc.analysis.references.contains(directory, path) {
                self.last_revision.advance()?;
                doc.revision = self.last_revision;
                self.checks.cancel(uri);
                doc.report = None;
                doc.deadline = Some(now);
            }
        }
        Ok(())
    }

    pub(crate) fn request_check(
        &mut self,
        uri: &Uri,
        trigger: Trigger,
        now: Instant,
    ) -> Result<(), RevisionExhausted> {
        let Some(doc) = self.documents.get_mut(uri) else { return Ok(()) };
        self.checks.cancel(uri);
        doc.report = None;
        if doc.query.is_some() || doc.deadline.is_some() {
            doc.deadline = Some(now);
        }
        if doc.annotated() {
            self.last_revision.advance()?;
            doc.cancel_pending(&mut self.responses);
            doc.pending = Some((self.last_revision, trigger));
        }
        Ok(())
    }

    pub(crate) fn close(&mut self, uri: &Uri) -> Option<Document> {
        self.checks.cancel(uri);
        let mut doc = self.documents.remove(uri)?;
        doc.cancel_pending(&mut self.responses);
        Some(doc)
    }

    pub(crate) fn shutdown(&mut self) {
        for uri in self.documents.keys().cloned().collect::<Vec<_>>() {
            self.close(&uri);
        }
        self.next_poll = None;
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.documents.values().filter_map(|doc| doc.deadline).chain(self.next_poll).min()
    }

    pub(crate) fn plan(&self, now: Instant, checking: Option<&Uri>) -> ReadPlan {
        let poll = checking.is_none() && self.next_poll.is_some_and(|deadline| deadline <= now);
        let mut plan = ReadPlan {
            workspace: self.workspace.clone(),
            pending: Vec::new(),
            peers: BTreeMap::new(),
            queries: BTreeMap::new(),
            references: BTreeMap::new(),
            cutoff: self.last_revision,
            poll,
            now,
        };
        for (uri, doc) in &self.documents {
            let Some(query) = &doc.query else { continue };
            let checking_doc = checking == Some(uri);
            if poll || doc.due(now) || checking_doc {
                plan.pending.push((uri.clone(), query.clone()));
            } else if let Some(path) = &doc.schema_path {
                plan.peers.entry(path.clone()).or_default().push((uri.clone(), query.clone()));
            }
            if !doc.analysis.references.is_empty()
                && let Some(directory) = query.parent()
            {
                let references = (directory.to_owned(), doc.analysis.references.clone());
                plan.references.insert(uri.clone(), references);
            }
            if checking_doc
                || (checking.is_none()
                    && matches!(doc.pending, Some((_, Trigger::Save | Trigger::Command(_)))))
            {
                plan.queries.insert(uri.clone(), (query.clone(), doc.text.len()));
            }
        }
        plan
    }

    pub(crate) fn apply_tick(
        &mut self,
        mut inputs: Inputs,
    ) -> Result<Vec<PublishDiagnosticsParams>, RevisionExhausted> {
        self.refresh_schemas(&mut inputs)?;
        let mut updates = Vec::new();
        for (uri, doc) in &mut self.documents {
            if !doc.due(inputs.now)
                || doc.revision > inputs.cutoff
                || doc.pending.as_ref().is_some_and(|(id, _)| *id > inputs.cutoff)
            {
                continue;
            }
            if !doc.refresh_analysis(&self.schemas) {
                continue;
            }
            doc.deadline = None;
            if let Some(job) = doc.pending_job(uri, &mut inputs, &self.schemas, &mut self.responses)
            {
                self.checks.enqueue(job);
            }
            updates.push(doc.diagnostics(uri));
        }
        Ok(updates)
    }

    pub(crate) fn dispatch(
        &mut self,
        job: &CheckJob,
        inputs: Inputs,
    ) -> Result<bool, RevisionExhausted> {
        if self.matching_document(job, inputs)?.is_some() && self.checks.current(job) {
            return Ok(true);
        }
        self.checks.finish(job);
        Ok(false)
    }

    fn matching_document(
        &mut self,
        job: &CheckJob,
        mut inputs: Inputs,
    ) -> Result<Option<&mut Document>, RevisionExhausted> {
        let changed = inputs.changed_references.contains_key(&job.uri);
        self.refresh_schemas(&mut inputs)?;
        if changed {
            return Ok(None);
        }
        let query = inputs.queries.get(&job.uri).and_then(|value| value.as_deref().ok());
        Ok(self.documents.get_mut(&job.uri).filter(|doc| doc.matches(job, &self.schemas, query)))
    }

    pub(crate) fn complete(
        &mut self,
        job: &CheckJob,
        result: Result<FileReport, CheckError>,
        inputs: Inputs,
    ) -> Update {
        if !self.checks.finish(job) || matches!(result, Err(CheckError::Cancelled)) {
            return Ok(None);
        }
        let Some(doc) = self.matching_document(job, inputs)? else { return Ok(None) };
        match result {
            Ok(report) => doc.report = Some(report),
            Err(error) => {
                doc.report = None;
                doc.analysis.check_unavailable(&doc.text, error.warning(job));
            }
        }
        Ok(Some(doc.diagnostics(&job.uri)))
    }

    fn refresh_schemas(&mut self, inputs: &mut Inputs) -> Result<(), RevisionExhausted> {
        if inputs.poll {
            self.next_poll = self
                .documents
                .values()
                .any(|doc| doc.query.is_some())
                .then(|| inputs.now + SCHEMA_POLL);
        }
        let changed = self.schemas.refresh(std::mem::take(&mut inputs.schemas), inputs.poll);
        for (uri, path) in std::mem::take(&mut inputs.selected) {
            let Some(doc) = self.documents.get_mut(&uri) else { continue };
            if doc.revision > inputs.cutoff {
                continue;
            }
            let schema_changed = doc.schema_path.as_ref() != Some(&path) || changed.contains(&path);
            if let Some(references) = inputs.changed_references.remove(&uri) {
                doc.analysis.references = references;
            } else if !schema_changed {
                continue;
            }
            self.checks.cancel(&uri);
            doc.report = None;
            if schema_changed {
                doc.schema_path = Some(path);
                doc.schema_revision.advance()?;
            }
            doc.deadline.get_or_insert(inputs.now);
        }
        Ok(())
    }
}

fn saved_query(
    doc: &mut Document,
    trigger: &Trigger,
    contents: Option<Result<String, ErrorKind>>,
) -> Result<String, CheckError> {
    let error = match contents {
        _ if matches!(trigger, Trigger::Mismatch) => CheckError::Unsaved,
        Some(Ok(query)) if same_text(&query, &doc.text) => return Ok(query),
        Some(Ok(_) | Err(ErrorKind::FileTooLarge)) => CheckError::Unsaved,
        Some(Err(_)) | None => CheckError::Unreadable,
    };
    if !matches!(trigger, Trigger::Command(_)) && doc.analysis.diagnostics.is_empty() {
        let message = if matches!(error, CheckError::Unsaved) {
            "The saved query differs from the buffer. Check the final newline, then save again"
                .to_owned()
        } else {
            error.to_string()
        };
        doc.analysis.check_unavailable(&doc.text, message);
    }
    Err(error)
}
