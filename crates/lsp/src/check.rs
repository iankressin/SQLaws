use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender, bounded};
use ls_types::Uri;
use sqlws_frontend::load_reference;
use thiserror::Error;

use crate::diagnostics::CheckInput;
use crate::session::Revision;

#[derive(Clone, Debug, Eq, PartialEq)]
enum Reference {
    Pending,
    Loaded(Arc<str>),
    Unavailable(String),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct References(BTreeMap<String, Reference>);

impl References {
    pub(crate) fn resolve(&mut self, known: &Self, name: &str) -> io::Result<String> {
        let saved = known.0.get(name).cloned().unwrap_or(Reference::Pending);
        let result = match &saved {
            Reference::Pending => Err(io::ErrorKind::WouldBlock.into()),
            Reference::Loaded(text) => Ok(text.to_string()),
            Reference::Unavailable(reason) => Err(io::Error::other(reason.clone())),
        };
        self.0.insert(name.to_owned(), saved);
        result
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn texts(&self) -> Result<BTreeMap<&str, &str>, CheckError> {
        self.0
            .iter()
            .map(|(name, reference)| match reference {
                Reference::Loaded(text) => Ok((name.as_str(), text.as_ref())),
                Reference::Pending | Reference::Unavailable(_) => Err(CheckError::Unreadable),
            })
            .collect()
    }

    pub(crate) fn pending(&self) -> bool {
        self.0.values().any(|entry| *entry == Reference::Pending)
    }

    pub(crate) fn contains(&self, directory: &Path, path: &Path) -> bool {
        self.0.keys().any(|name| directory.join(name) == path)
    }

    pub(crate) fn changes(&self, directory: &Path) -> Option<Self> {
        let read = |name: &String| {
            let result = match load_reference(directory, name) {
                Ok(text) => Reference::Loaded(text.into()),
                Err(error) => Reference::Unavailable(error.to_string()),
            };
            (name.clone(), result)
        };
        let current = Self(self.0.keys().map(read).collect());
        (current != *self).then_some(current)
    }
}

#[derive(Debug, Error)]
pub(crate) enum CheckError {
    #[error("Install sqlws or set sqlwsPath to its absolute path")]
    Launch,
    #[error("Incompatible report. Use matching sqlws and sqlws-lsp versions")]
    Incompatible,
    #[error("Incompatible report over 64 MiB. Check sqlwsPath or reduce the verification bound")]
    Oversized,
    #[error("{0}")]
    Failed(ExitStatus),
    #[error("I/O error")]
    Io,
    #[error("Check cancelled")]
    Cancelled,
    #[error("Save the query before checking")]
    Unsaved,
    #[error("Cannot read the saved query. Check the file and its permissions, then save again")]
    Unreadable,
}

impl CheckError {
    pub(crate) fn warning(&self, job: &CheckJob) -> String {
        if !matches!(self, Self::Failed(_) | Self::Io) {
            return self.to_string();
        }
        let quote = |path: &Path| {
            let escape = if cfg!(windows) { "''" } else { "'\\''" };
            path.to_string_lossy().replace('\'', escape)
        };
        let prefix = if cfg!(windows) { "& " } else { "" };
        let checker = match &job.sqlws_path {
            Some(path) => format!("{prefix}'{}'", quote(path)),
            None => "sqlws".to_owned(),
        };
        let (schema, query) = (quote(&job.schema_path), quote(&job.query_path));
        format!("{self}. Run {checker} check --schema '{schema}' --format json '{query}' manually")
    }
}

#[derive(Debug)]
pub(crate) struct CheckJob {
    pub(crate) id: Revision,
    pub(crate) uri: Uri,
    pub(crate) revision: Revision,
    pub(crate) schema_revision: Revision,
    pub(crate) query_path: PathBuf,
    pub(crate) schema_path: PathBuf,
    pub(crate) sqlws_path: Option<PathBuf>,
    pub(crate) query: String,
    pub(crate) schema: Vec<u8>,
    pub(crate) references: References,
    pub(crate) input: CheckInput,
}

#[derive(Debug)]
struct Active {
    id: Revision,
    uri: Uri,
    cancel: Option<Sender<()>>,
}

#[derive(Debug, Default)]
pub(crate) struct Checks {
    pending: VecDeque<CheckJob>,
    active: Option<Active>,
}

impl Checks {
    pub(crate) fn enqueue(&mut self, job: CheckJob) {
        self.cancel(&job.uri);
        self.pending.push_back(job);
    }

    pub(crate) fn next(&mut self) -> Option<(CheckJob, Receiver<()>)> {
        if self.active.is_some() {
            return None;
        }
        let job = self.pending.pop_front()?;
        let (sender, receiver) = bounded(1);
        self.active = Some(Active { id: job.id, uri: job.uri.clone(), cancel: Some(sender) });
        Some((job, receiver))
    }

    pub(crate) fn current(&self, job: &CheckJob) -> bool {
        self.active.as_ref().is_some_and(|active| {
            active.id == job.id && active.uri == job.uri && active.cancel.is_some()
        })
    }

    pub(crate) fn finish(&mut self, job: &CheckJob) -> bool {
        self.active
            .take_if(|active| active.id == job.id && active.uri == job.uri)
            .is_some_and(|active| active.cancel.is_some())
    }

    pub(crate) fn cancel(&mut self, uri: &Uri) {
        self.pending.retain(|job| &job.uri != uri);
        if let Some(active) = &mut self.active
            && &active.uri == uri
            && let Some(sender) = active.cancel.take()
        {
            let _ = sender.try_send(());
        }
    }
}
