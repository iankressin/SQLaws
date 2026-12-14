use std::thread;
use std::time::Duration;

use ls_types::{Position, Range, Uri};
use lsp_server::{Connection, Message, Notification, Request, Response};
use serde_json::{Value, json};
use sqlws_frontend::{TextSpan, check_sql_syntax, diagnostic_span};

use crate::position::{offset, range};
use crate::server::serve;
use crate::session::Session;

const URI: &str = "file:///query.sql";

fn receive(client: &Connection) -> Message {
    client.receiver.recv_timeout(Duration::from_secs(3)).unwrap()
}

fn request(client: &Connection, id: i32, method: &str, params: Value) -> Response {
    let request = Request::new(id.into(), method.to_owned(), params);
    client.sender.send(request.into()).unwrap();
    let Message::Response(response) = receive(client) else { panic!("expected a response") };
    assert_eq!(response.id, id.into());
    response
}

fn notify(client: &Connection, method: &str, params: Value) {
    client.sender.send(Notification::new(method.to_owned(), params).into()).unwrap();
}

fn open() -> Value {
    json!({"textDocument": {"uri": URI, "languageId": "sql", "version": 1, "text": "SELECT 1"}})
}

fn change(version: i32, text: &str) -> Value {
    json!({"textDocument": {"uri": URI, "version": version}, "contentChanges": [{"text": text}]})
}

#[test]
fn session_lifecycle() {
    let (server, client) = Connection::memory();
    let handle = thread::spawn(move || serve(&server));
    let invalid = request(&client, 1, "initialize", json!({"capabilities": 42}));
    assert_eq!(invalid.error.unwrap().code, -32602);
    let init = request(&client, 2, "initialize", json!({"capabilities": {}}));
    let capabilities = &init.result.unwrap()["capabilities"];
    assert_eq!(capabilities["textDocumentSync"]["change"], 1);
    assert_eq!(capabilities["textDocumentSync"]["openClose"], true);
    assert_eq!(capabilities["textDocumentSync"]["save"], true);
    assert_eq!(capabilities["positionEncoding"], "utf-16");
    notify(&client, "initialized", json!({}));

    notify(&client, "textDocument/didOpen", open());
    notify(&client, "textDocument/didChange", change(3, "SELECT 3"));
    notify(&client, "textDocument/didChange", change(2, "SELECT 2"));
    notify(&client, "textDocument/didChange", json!({"contentChanges": false}));
    let document = json!({"textDocument": {"uri": URI}});
    notify(&client, "textDocument/didSave", document.clone());
    notify(&client, "textDocument/didClose", document);
    let Message::Notification(clear) = receive(&client) else { panic!("expected diagnostics") };
    assert_eq!(clear.method, "textDocument/publishDiagnostics");
    assert_eq!(clear.params, json!({"uri": URI, "version": 3, "diagnostics": []}));

    let unknown = request(&client, 3, "unknown", Value::Null);
    assert_eq!(unknown.error.unwrap().code, -32601);
    let invalid = request(&client, 4, "shutdown", json!({"unexpected": true}));
    assert_eq!(invalid.error.unwrap().code, -32602);
    let shutdown = request(&client, 5, "shutdown", Value::Null);
    assert_eq!(shutdown.result, Some(Value::Null));
    notify(&client, "exit", Value::Null);
    handle.join().unwrap().unwrap();
}

#[test]
fn versioned_buffers() {
    let mut session = Session::default();
    let uri: Uri = URI.parse().unwrap();
    session.open(serde_json::from_value(open()).unwrap()).unwrap();
    let first = session.documents[&uri].revision;
    session.change(serde_json::from_value(change(3, "SELECT 3")).unwrap()).unwrap();
    let replacement = &session.documents[&uri];
    assert_eq!(replacement.text, "SELECT 3");
    assert_eq!(replacement.version, 3);
    let current = replacement.revision;
    assert_ne!(current, first);

    let mut partial = change(4, "partial");
    partial["contentChanges"][0]["range"] = json!(Range::default());
    for ignored in [change(2, "stale"), change(3, "duplicate"), partial] {
        session.change(serde_json::from_value(ignored).unwrap()).unwrap();
        let unchanged = &session.documents[&uri];
        assert_eq!(unchanged.text, "SELECT 3");
        assert_eq!(unchanged.version, 3);
        assert_eq!(unchanged.revision, current);
    }
    session.save(serde_json::from_value(json!({"textDocument": {"uri": URI}})).unwrap());
    assert_eq!(session.documents[&uri].saved_revision, Some(current));
    session.close(&uri);
    assert!(!session.documents.contains_key(&uri));
    session.open(serde_json::from_value(open()).unwrap()).unwrap();
    let reopened = &session.documents[&uri];
    assert_ne!(reopened.revision, first);
    assert_ne!(reopened.revision, current);
    assert_eq!(reopened.saved_revision, None);
}

#[test]
fn exit_without_shutdown_fails() {
    let (server, client) = Connection::memory();
    notify(&client, "exit", Value::Null);
    assert!(serve(&server).is_err());
}

#[test]
fn positions_round_trip() {
    let text = "é🦀\r\nx";
    for (input, byte, position) in [
        ("", 0, Position::new(0, 0)),
        (text, 2, Position::new(0, 1)),
        (text, 6, Position::new(0, 3)),
        (text, 8, Position::new(1, 0)),
        (text, 9, Position::new(1, 1)),
        ("x\n", 2, Position::new(1, 0)),
        ("x\ry", 2, Position::new(1, 0)),
    ] {
        let span = TextSpan { offset: byte, len: 0 };
        assert_eq!(range(input, span), Some(Range::new(position, position)));
        assert_eq!(offset(input, position), Some(byte));
    }
    assert_eq!(
        range(text, TextSpan { offset: 2, len: 7 }),
        Some(Range::new(Position::new(0, 1), Position::new(1, 1)))
    );
    assert_eq!(offset(text, Position::new(0, 4)), Some(6));
    assert_eq!(offset(text, Position::new(1, u32::MAX)), Some(9));
    assert_eq!(offset("", Position::new(0, 1)), Some(0));
    for position in [Position::new(0, 2), Position::new(2, 0)] {
        assert_eq!(offset(text, position), None);
    }
    for (start, len) in [(1, 1), (2, 1), (7, 0), (8, 2), (10, 0), (1, usize::MAX)] {
        assert_eq!(range(text, TextSpan { offset: start, len }), None);
    }
}

#[test]
fn parser_error_after_same_line_unicode() {
    let sql = "-- header\r\nSELECT 'é🦀', ) FROM orders";
    let error = check_sql_syntax(sql).unwrap_err();
    let span = diagnostic_span(sql, &error).unwrap();
    assert_eq!(&sql[span.offset..span.offset + span.len], ")");
    let expected = Range::new(Position::new(1, 14), Position::new(1, 15));
    assert_eq!(range(sql, span), Some(expected));
    assert_eq!(offset(sql, expected.start), Some(span.offset));
}
