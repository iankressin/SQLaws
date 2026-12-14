use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded, never, select_biased, unbounded};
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
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use serde_json::Value;
use sqlws_frontend::{DirectiveHelp, directive_help};
use thiserror::Error;

use crate::check::{CheckError, CheckJob};
use crate::report::FileReport;
use crate::session::{Inputs, ReadPlan, RevisionExhausted, Session, Trigger};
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

type Job = (CheckJob, Receiver<()>);
type Reply = (CheckJob, Result<FileReport, CheckError>);

enum Purpose {
    Validate,
    Dispatch(Job),
    Complete(Reply),
}

pub(crate) struct Worker {
    jobs: Sender<Job>,
    pub(crate) replies: Receiver<Reply>,
    requests: Sender<ReadPlan>,
    ready: Receiver<Inputs>,
    reading: Option<Purpose>,
    backlog: Option<usize>,
}

impl Worker {
    pub(crate) fn new(jobs: Sender<Job>, replies: Receiver<Reply>) -> Result<Self, ServerError> {
        let (requests, plans) = bounded::<ReadPlan>(1);
        let (loaded, ready) = bounded(1);
        thread::Builder::new()
            .spawn(move || plans.iter().try_for_each(|plan| loaded.send(plan.read())))
            .map_err(|_| ServerError::Worker)?;
        Ok(Self { jobs, replies, requests, ready, reading: None, backlog: None })
    }

    fn start(
        &mut self,
        session: &Session,
        now: Instant,
        purpose: Purpose,
    ) -> Result<(), ServerError> {
        let checking = match &purpose {
            Purpose::Validate => None,
            Purpose::Dispatch((job, _)) | Purpose::Complete((job, _)) => Some(&job.uri),
        };
        self.requests.send(session.plan(now, checking)).map_err(|_| ServerError::Worker)?;
        self.reading = Some(purpose);
        Ok(())
    }

    fn apply(
        &mut self,
        connection: &Connection,
        session: &mut Session,
        inputs: Inputs,
    ) -> Result<(), ServerError> {
        match self.reading.take().ok_or(ServerError::Worker)? {
            Purpose::Validate => {
                let updates = session.apply_tick(inputs)?;
                respond(connection, session)?;
                for update in updates {
                    publish(connection, session, update)?;
                }
            }
            Purpose::Dispatch(job) => {
                if session.dispatch(&job.0, inputs)? {
                    self.jobs.send(job).map_err(|_| ServerError::Worker)?;
                }
            }
            Purpose::Complete((job, result)) => {
                if let Some(update) = session.complete(&job, result, inputs)? {
                    publish(connection, session, update)?;
                }
            }
        }
        Ok(())
    }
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
        event_loop(connection, clock, &mut Worker::new(jobs, replies)?)
    })
}

fn event_loop(
    connection: &Connection,
    mut clock: impl FnMut() -> Instant,
    worker: &mut Worker,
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
            Message::Request(request)
                if phase == Phase::Running && request.method == ExecuteCommand::METHOD =>
            {
                execute(&mut session, request, clock())?;
            }
            Message::Request(request) => {
                let response = handle_request(&mut phase, &mut session, request, &catalog);
                respond(connection, &mut session)?;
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
    worker: &mut Worker,
) -> Result<Message, ServerError> {
    loop {
        respond(connection, session)?;
        let now = clock();
        let deadline = session.deadline();
        if worker.reading.is_none() && worker.replies.is_empty() {
            if let Some(job) = session.checks.next() {
                worker.start(session, now, Purpose::Dispatch(job))?;
            } else if deadline.is_some_and(|deadline| deadline <= now) {
                worker.start(session, now, Purpose::Validate)?;
            }
        }
        let mut wait = Duration::MAX;
        let idle = worker.reading.is_none();
        if idle && let Some(deadline) = deadline {
            wait = deadline.saturating_duration_since(now);
        }
        let replies = if idle { worker.replies.clone() } else { never() };
        if !worker.ready.is_empty() || !replies.is_empty() {
            worker.backlog.get_or_insert_with(|| connection.receiver.len().max(1));
        }
        let client = if worker.backlog == Some(0) { never() } else { connection.receiver.clone() };
        select_biased! {
            recv(client) -> message => {
                if let Some(left) = &mut worker.backlog {
                    *left = left.saturating_sub(1);
                }
                return message.map_err(|_| ServerError::Disconnected);
            }
            recv(worker.ready) -> inputs => {
                worker.apply(connection, session, inputs.map_err(|_| ServerError::Worker)?)?;
            }
            recv(replies) -> reply => {
                let reply = reply.map_err(|_| ServerError::Worker)?;
                worker.start(session, clock(), Purpose::Complete(reply))?;
            }
            default(wait) => {}
        }
        worker.backlog = None;
    }
}

fn respond(connection: &Connection, session: &mut Session) -> Result<(), ServerError> {
    for response in session.responses.drain(..) {
        send(connection, response.into())?;
    }
    Ok(())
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
            if let Some(response) = editor_request(session, request, catalog) {
                return response;
            }
            (ErrorCode::InvalidParams, "Invalid parameters or document")
        }
        Phase::Shutdown => (ErrorCode::InvalidRequest, "Server has shut down"),
    };
    Response::new_err(id, code as i32, message.to_owned())
}

fn editor_request(
    session: &Session,
    request: Request,
    catalog: &[DirectiveHelp],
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
        _ => Response::new_err(id, ErrorCode::MethodNotFound as i32, "Method not found".to_owned()),
    })
}

fn execute(session: &mut Session, request: Request, now: Instant) -> Result<(), RevisionExhausted> {
    if let Ok(params) = serde_json::from_value::<ExecuteCommandParams>(request.params)
        && params.command == CHECK
        && let [Value::String(uri)] = params.arguments.as_slice()
        && let Ok(uri) = uri.parse::<Uri>()
        && session.documents.get(&uri).is_some_and(crate::session::Document::annotated)
    {
        return session.request_check(&uri, Trigger::Command(request.id), now);
    }
    session.responses.push(Response::new_err(
        request.id,
        ErrorCode::InvalidParams as i32,
        "Invalid parameters or document".to_owned(),
    ));
    Ok(())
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
                session.save(params, now)?;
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
