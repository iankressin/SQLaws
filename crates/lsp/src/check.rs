use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use crossbeam_channel::{Receiver, Sender, bounded};
use ls_types::Uri;
use thiserror::Error;

use crate::diagnostics::CheckInput;
use crate::session::Revision;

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
        let message = format!("Check unavailable: {self}");
        if !matches!(self, Self::Failed(_) | Self::Io) {
            return message;
        }
        let quote = |path: &Path| {
            let escape = if cfg!(windows) { "''" } else { "'\\''" };
            path.to_string_lossy().replace('\'', escape)
        };
        let checker = job.sqlws_path.as_deref().map_or_else(
            || "sqlws".to_owned(),
            |path| {
                let prefix = if cfg!(windows) { "& " } else { "" };
                format!("{prefix}'{}'", quote(path))
            },
        );
        format!(
            "{message}. Run {checker} check --schema '{}' --format json '{}' manually",
            quote(&job.schema_path),
            quote(&job.query_path)
        )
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
    pub(crate) input: CheckInput,
}

#[derive(Debug)]
struct Active {
    id: Revision,
    uri: Uri,
    cancel: Option<Sender<()>>,
}

impl Active {
    fn cancel(&mut self) {
        if let Some(sender) = self.cancel.take() {
            let _ = sender.try_send(());
        }
    }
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
        {
            active.cancel();
        }
    }

    pub(crate) fn shutdown(&mut self) {
        self.pending.clear();
        if let Some(active) = &mut self.active {
            active.cancel();
        }
    }
}
