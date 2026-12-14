use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, select_biased, unbounded};
use ls_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument, Exit,
    Notification as _, PublishDiagnostics,
};
use ls_types::request::{
    CodeActionRequest, Completion, ExecuteCommand, HoverRequest, Initialize,
    InlayHintRefreshRequest, InlayHintRequest, Request as _, SemanticTokensFullRequest, Shutdown,
};
use ls_types::{
    CodeActionParams, Command, CompletionOptions, CompletionParams, DidCloseTextDocumentParams,
    ExecuteCommandOptions, ExecuteCommandParams, HoverParams, InitializeResult, InlayHintParams,
    OneOf, PositionEncodingKind, PublishDiagnosticsParams, SemanticTokensParams,
    ServerCapabilities, TextDocumentSyncKind, TextDocumentSyncOptions, Uri,
};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use serde_json::Value;
use sqlws_frontend::{DirectiveHelp, directive_help};
use thiserror::Error;

use crate::check::{CheckError, CheckJob};
use crate::report::FileReport;
use crate::session::{RevisionExhausted, Session};
use crate::{help, results, tokens, worker};

const CHECK: &str = "sqlws.check";

#[derive(Debug, Error)]
pub(crate) enum ServerError {
    #[error("client disconnected")]
    Disconnected,
    #[error("client exited without shutdown")]
    UnexpectedExit,
    #[error("checker worker unavailable")]
    Worker,
    #[error("law documentation unavailable")]
    Catalog,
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
    let catalog = directive_help().map_err(|_| ServerError::Catalog)?;
    loop {
        let message = match phase {
            Phase::Running => receive(connection, &mut session, &mut clock, worker)?,
            Phase::Starting | Phase::Shutdown => {
                connection.receiver.recv().map_err(|_| ServerError::Disconnected)?
            }
        };
        match message {
            Message::Request(request) => {
                let response = handle_request(&mut phase, &mut session, request, &catalog, clock());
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
                publish(connection, session, update)?;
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
                    publish(connection, session, update)?;
                }
            }
            default(wait) => {}
        }
    }
}

fn publish(
    connection: &Connection,
    session: &mut Session,
    update: PublishDiagnosticsParams,
) -> Result<(), ServerError> {
    let refresh = session.hint_refresh(&update.uri)?;
    let note = Notification::new(PublishDiagnostics::METHOD.to_owned(), update);
    send(connection, note.into())?;
    if let Some(id) = refresh {
        let request = Request::new(id.into(), InlayHintRefreshRequest::METHOD.to_owned(), ());
        send(connection, request.into())?;
    }
    Ok(())
}

fn send(connection: &Connection, message: Message) -> Result<(), ServerError> {
    connection.sender.send(message).map_err(|_| ServerError::Disconnected)
}

fn handle_request(
    phase: &mut Phase,
    session: &mut Session,
    request: Request,
    catalog: &[DirectiveHelp],
    now: Instant,
) -> Response {
    let id = request.id.clone();
    let method = request.method.as_str();
    let (code, message) = match phase {
        Phase::Starting if method == Initialize::METHOD => {
            if let Ok(params) = serde_json::from_value(request.params) {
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
            if request.params.is_null() {
                session.shutdown();
                *phase = Phase::Shutdown;
                return Response::new_ok(id, ());
            }
            (ErrorCode::InvalidParams, "Invalid shutdown parameters")
        }
        Phase::Running => {
            if let Some(response) = editor_request(session, request, catalog, now) {
                return response;
            }
            (ErrorCode::InvalidParams, "Invalid parameters or document")
        }
        Phase::Shutdown => (ErrorCode::InvalidRequest, "Server has shut down"),
    };
    Response::new_err(id, code as i32, message.to_owned())
}

fn editor_request(
    session: &mut Session,
    request: Request,
    catalog: &[DirectiveHelp],
    now: Instant,
) -> Option<Response> {
    let Request { id, method, params } = request;
    let documents = &session.documents;
    Some(match method.as_str() {
        SemanticTokensFullRequest::METHOD => {
            let params: SemanticTokensParams = serde_json::from_value(params).ok()?;
            let doc = documents.get(&params.text_document.uri)?;
            Response::new_ok(id, tokens::tokens(doc))
        }
        Completion::METHOD => {
            let params: CompletionParams = serde_json::from_value(params).ok()?;
            let at = params.text_document_position;
            let doc = documents.get(&at.text_document.uri)?;
            Response::new_ok(id, help::complete(doc, at.position, catalog, session.snippets))
        }
        HoverRequest::METHOD => {
            let params: HoverParams = serde_json::from_value(params).ok()?;
            let at = params.text_document_position_params;
            let doc = documents.get(&at.text_document.uri)?;
            Response::new_ok(id, help::hover(doc, at.position, catalog))
        }
        InlayHintRequest::METHOD => {
            let params: InlayHintParams = serde_json::from_value(params).ok()?;
            let doc = documents.get(&params.text_document.uri)?;
            Response::new_ok(id, results::hints(doc, params.range))
        }
        CodeActionRequest::METHOD => {
            let params: CodeActionParams = serde_json::from_value(params).ok()?;
            let uri = params.text_document.uri;
            let mut actions = Vec::new();
            if documents.get(&uri)?.annotated() {
                actions.push(Command::new(
                    "SQLWS — Check saved query".to_owned(),
                    CHECK.to_owned(),
                    Some(vec![Value::String(uri.as_str().to_owned())]),
                ));
            }
            Response::new_ok(id, actions)
        }
        ExecuteCommand::METHOD => {
            let params = serde_json::from_value(params).ok()?;
            return execute(session, id, &params, now);
        }
        _ => Response::new_err(id, ErrorCode::MethodNotFound as i32, "Method not found".to_owned()),
    })
}

fn execute(
    session: &mut Session,
    id: RequestId,
    params: &ExecuteCommandParams,
    now: Instant,
) -> Option<Response> {
    let [Value::String(uri)] = params.arguments.as_slice() else { return None };
    let uri = uri.parse::<Uri>().ok()?;
    if params.command != CHECK || !session.documents.get(&uri)?.annotated() {
        return None;
    }
    Some(match session.request_check(&uri, now) {
        Ok(()) => Response::new_ok(id, ()),
        Err(error) => Response::new_err(id, ErrorCode::RequestFailed as i32, error.to_string()),
    })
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
        semantic_tokens_provider: Some(tokens::options().into()),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec!["@".to_owned(), " ".to_owned()]),
            ..CompletionOptions::default()
        }),
        hover_provider: Some(true.into()),
        inlay_hint_provider: Some(OneOf::Left(true)),
        code_action_provider: Some(true.into()),
        execute_command_provider: Some(ExecuteCommandOptions {
            commands: vec![CHECK.to_owned()],
            ..ExecuteCommandOptions::default()
        }),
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
            if let Ok(params) = serde_json::from_value(note.params)
                && let Some(update) = session.open(params, now)?
            {
                publish(connection, session, update)?;
            }
        }
        DidChangeTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value(note.params)
                && let Some(update) = session.change(params, now)?
            {
                publish(connection, session, update)?;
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
                publish(connection, session, clear)?;
            }
        }
        _ => {}
    }
    Ok(())
}
