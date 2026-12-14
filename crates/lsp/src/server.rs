use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, select_biased, unbounded};
use ls_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument, Exit,
    Notification as _, PublishDiagnostics,
};
use ls_types::request::{Initialize, Request as _, Shutdown};
use ls_types::{
    DidCloseTextDocumentParams, InitializeResult, PositionEncodingKind, PublishDiagnosticsParams,
    ServerCapabilities, TextDocumentSyncKind, TextDocumentSyncOptions,
};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use thiserror::Error;

use crate::check::{CheckError, CheckJob};
use crate::report::FileReport;
use crate::session::{RevisionExhausted, Session};
use crate::worker;

#[derive(Debug, Error)]
pub(crate) enum ServerError {
    #[error("client disconnected")]
    Disconnected,
    #[error("client exited without shutdown")]
    UnexpectedExit,
    #[error("checker worker unavailable")]
    Worker,
    #[error(transparent)]
    Revision(#[from] RevisionExhausted),
}

#[derive(Debug, Eq, PartialEq)]
enum Phase {
    Starting,
    Running,
    Shutdown,
}

pub(crate) fn serve(connection: &Connection) -> Result<(), ServerError> {
    serve_with_clock(connection, Instant::now)
}

pub(crate) fn serve_with_clock(
    connection: &Connection,
    clock: impl FnMut() -> Instant,
) -> Result<(), ServerError> {
    serve_with_worker(connection, clock, worker::run)
}

pub(crate) struct Worker {
    pub(crate) jobs: Sender<(CheckJob, Receiver<()>)>,
    pub(crate) replies: Receiver<(CheckJob, Result<FileReport, CheckError>)>,
}

pub(crate) fn serve_with_worker(
    connection: &Connection,
    clock: impl FnMut() -> Instant,
    run: impl Fn(&CheckJob, &Receiver<()>) -> Result<FileReport, CheckError> + Send,
) -> Result<(), ServerError> {
    let (jobs, pending) = unbounded();
    let (completed, replies) = unbounded();
    let work = move || {
        for (job, cancel) in pending {
            let result = run(&job, &cancel);
            if completed.send((job, result)).is_err() {
                break;
            }
        }
    };
    thread::scope(|scope| {
        thread::Builder::new().spawn_scoped(scope, work).map_err(|_| ServerError::Worker)?;
        event_loop(connection, clock, &Worker { jobs, replies })
    })
}

fn event_loop(
    connection: &Connection,
    mut clock: impl FnMut() -> Instant,
    worker: &Worker,
) -> Result<(), ServerError> {
    let mut phase = Phase::Starting;
    let mut session = Session::default();
    loop {
        let message = match phase {
            Phase::Running => receive(connection, &mut session, &mut clock, worker)?,
            Phase::Starting | Phase::Shutdown => {
                connection.receiver.recv().map_err(|_| ServerError::Disconnected)?
            }
        };
        match message {
            Message::Request(request) => {
                let response = handle_request(&mut phase, &mut session, request);
                send(connection, response.into())?;
            }
            Message::Notification(note) if note.method == Exit::METHOD => {
                return if phase == Phase::Shutdown {
                    Ok(())
                } else {
                    Err(ServerError::UnexpectedExit)
                };
            }
            Message::Notification(note) => {
                if phase == Phase::Running {
                    handle_notification(connection, &mut session, note, clock())?;
                }
            }
            Message::Response(_) => {}
        }
    }
}

pub(crate) fn receive(
    connection: &Connection,
    session: &mut Session,
    clock: &mut impl FnMut() -> Instant,
    worker: &Worker,
) -> Result<Message, ServerError> {
    loop {
        let now = clock();
        let due = session.deadline().is_some_and(|deadline| deadline <= now);
        if due {
            for update in session.tick(now)? {
                publish(connection, update)?;
            }
        }
        if let Some(job) = session.next_check(now)? {
            worker.jobs.send(job).map_err(|_| ServerError::Worker)?;
        }
        let wait = if due {
            Duration::ZERO
        } else {
            session
                .deadline()
                .map_or(Duration::MAX, |deadline| deadline.saturating_duration_since(now))
        };
        select_biased! {
            recv(connection.receiver) -> message => return message.map_err(|_| ServerError::Disconnected),
            recv(worker.replies) -> reply => {
                let (job, result) = reply.map_err(|_| ServerError::Worker)?;
                if let Some(update) = session.finish(&job, result, clock())? {
                    publish(connection, update)?;
                }
            }
            default(wait) => {}
        }
    }
}

fn publish(connection: &Connection, update: PublishDiagnosticsParams) -> Result<(), ServerError> {
    let note = Notification::new(PublishDiagnostics::METHOD.to_owned(), update);
    send(connection, note.into())
}

fn send(connection: &Connection, message: Message) -> Result<(), ServerError> {
    connection.sender.send(message).map_err(|_| ServerError::Disconnected)
}

fn handle_request(phase: &mut Phase, session: &mut Session, request: Request) -> Response {
    let Request { id, method, params } = request;
    let (code, message) = match phase {
        Phase::Starting if method == Initialize::METHOD => {
            if let Ok(params) = serde_json::from_value(params) {
                *session = Session::initialize(params);
                *phase = Phase::Running;
                return Response::new_ok(id, initialize_result());
            }
            (ErrorCode::InvalidParams, "Invalid initialize parameters")
        }
        Phase::Starting => (ErrorCode::ServerNotInitialized, "Expected initialize"),
        Phase::Running if method == Initialize::METHOD => {
            (ErrorCode::InvalidRequest, "Already initialized")
        }
        Phase::Running if method == Shutdown::METHOD => {
            if params.is_null() {
                session.shutdown();
                *phase = Phase::Shutdown;
                return Response::new_ok(id, ());
            }
            (ErrorCode::InvalidParams, "Invalid shutdown parameters")
        }
        Phase::Running => (ErrorCode::MethodNotFound, "Method not found"),
        Phase::Shutdown => (ErrorCode::InvalidRequest, "Server has shut down"),
    };
    Response::new_err(id, code as i32, message.to_owned())
}

fn initialize_result() -> InitializeResult {
    let sync = TextDocumentSyncOptions {
        open_close: Some(true),
        change: Some(TextDocumentSyncKind::FULL),
        save: Some(true.into()),
        ..TextDocumentSyncOptions::default()
    };
    let capabilities = ServerCapabilities {
        position_encoding: Some(PositionEncodingKind::UTF16),
        text_document_sync: Some(sync.into()),
        ..ServerCapabilities::default()
    };
    InitializeResult { capabilities, ..InitializeResult::default() }
}

fn handle_notification(
    connection: &Connection,
    session: &mut Session,
    note: Notification,
    now: Instant,
) -> Result<(), ServerError> {
    match note.method.as_str() {
        DidOpenTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value(note.params) {
                session.open(params, now)?;
            }
        }
        DidChangeTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value(note.params) {
                session.change(params, now)?;
            }
        }
        DidSaveTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value(note.params) {
                session.save(params, now);
            }
        }
        DidCloseTextDocument::METHOD => {
            let Ok(params) = serde_json::from_value::<DidCloseTextDocumentParams>(note.params)
            else {
                return Ok(());
            };
            let uri = params.text_document.uri;
            if let Some(document) = session.close(&uri) {
                let clear = PublishDiagnosticsParams::new(uri, Vec::new(), Some(document.version));
                publish(connection, clear)?;
            }
        }
        _ => {}
    }
    Ok(())
}
