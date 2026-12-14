use ls_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument, Exit,
    Notification as _, PublishDiagnostics,
};
use ls_types::request::{Initialize, Request as _, Shutdown};
use ls_types::{
    DidCloseTextDocumentParams, InitializeParams, InitializeResult, PositionEncodingKind,
    PublishDiagnosticsParams, ServerCapabilities, TextDocumentSyncKind, TextDocumentSyncOptions,
};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use thiserror::Error;

use crate::session::{RevisionExhausted, Session};

#[derive(Debug, Error)]
pub(crate) enum ServerError {
    #[error("client disconnected")]
    Disconnected,
    #[error("client exited without shutdown")]
    UnexpectedExit,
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
    let mut phase = Phase::Starting;
    let mut session = Session::default();
    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                let response = handle_request(&mut phase, request);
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
                    handle_notification(connection, &mut session, note)?;
                }
            }
            Message::Response(_) => {}
        }
    }
    Err(ServerError::Disconnected)
}

fn send(connection: &Connection, message: Message) -> Result<(), ServerError> {
    connection.sender.send(message).map_err(|_| ServerError::Disconnected)
}

fn handle_request(phase: &mut Phase, request: Request) -> Response {
    let Request { id, method, params } = request;
    let (code, message) = match phase {
        Phase::Starting if method == Initialize::METHOD => {
            if serde_json::from_value::<InitializeParams>(params).is_ok() {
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
) -> Result<(), ServerError> {
    match note.method.as_str() {
        DidOpenTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value(note.params) {
                session.open(params)?;
            }
        }
        DidChangeTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value(note.params) {
                session.change(params)?;
            }
        }
        DidSaveTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value(note.params) {
                session.save(params);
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
                let note = Notification::new(PublishDiagnostics::METHOD.to_owned(), clear);
                send(connection, note.into())?;
            }
        }
        _ => {}
    }
    Ok(())
}
