use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use ls_types::{Diagnostic, DiagnosticSeverity, Position, PublishDiagnosticsParams, Range, Uri};
use lsp_server::{Connection, Message, Notification, Request, Response};
use serde_json::{Value, json};

pub(crate) const SCHEMA: &str = r#"
[[tables]]
name = "orders"
columns = [{ name = "order_id", type = "int", nullable = false }]
"#;

pub(crate) fn range_of(start: (u32, u32), end: (u32, u32)) -> Range {
    Range::new(Position::new(start.0, start.1), Position::new(end.0, end.1))
}

pub(crate) struct Project(pub(crate) PathBuf);

impl Project {
    pub(crate) fn new(name: &str) -> Self {
        let temp = std::path::absolute(std::env::temp_dir()).unwrap();
        let dir = temp.join(format!("sqlws {name} {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    pub(crate) fn uri(&self, file: &str) -> Uri {
        Uri::from_file_path(self.0.join(file)).unwrap()
    }

    pub(crate) fn write(&self, file: &str, text: &str) -> PathBuf {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn open_params(uri: &Uri, text: &str) -> Value {
    json!({"textDocument": {"uri": uri, "languageId": "sql", "version": 1, "text": text}})
}

pub(crate) fn change_params(uri: &Uri, version: i32, text: &str) -> Value {
    json!({"textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": text}]})
}

pub(crate) fn document(uri: &Uri) -> Value {
    json!({"textDocument": {"uri": uri}})
}

pub(crate) fn receive(client: &Connection) -> Message {
    client.receiver.recv_timeout(Duration::from_secs(3)).unwrap()
}

pub(crate) fn send_request(client: &Connection, id: i32, method: &str, params: Value) {
    client.sender.send(Request::new(id.into(), method.to_owned(), params).into()).unwrap();
}

pub(crate) fn request(client: &Connection, id: i32, method: &str, params: Value) -> Response {
    send_request(client, id, method, params);
    let Message::Response(response) = receive(client) else { panic!("expected a response") };
    assert_eq!(response.id, id.into());
    response
}

pub(crate) fn notify(client: &Connection, method: &str, params: Value) {
    client.sender.send(Notification::new(method.to_owned(), params).into()).unwrap();
}

pub(crate) fn initialize(client: &Connection, init: Value) -> Value {
    let result = editor_result(client, "initialize", init);
    notify(client, "initialized", json!({}));
    result
}

pub(crate) fn exit(client: &Connection) {
    let response = request(client, 2, "shutdown", Value::Null);
    assert!(response.error.is_none(), "{:?}", response.error);
    assert_eq!(response.result.unwrap_or_default(), Value::Null);
    notify(client, "exit", Value::Null);
}

pub(crate) fn editor_open(client: &Connection, uri: &Uri, text: &str) {
    notify(client, "textDocument/didOpen", open_params(uri, text));
}

pub(crate) fn published(client: &Connection, uri: &Uri, version: i32) -> Vec<Diagnostic> {
    let Message::Notification(note) = receive(client) else { panic!("expected diagnostics") };
    assert_eq!(note.method, "textDocument/publishDiagnostics");
    let params: PublishDiagnosticsParams = serde_json::from_value(note.params).unwrap();
    assert_eq!(params.uri.as_str(), uri.as_str());
    assert_eq!(params.version, Some(version));
    params.diagnostics
}

pub(crate) fn editor_result(client: &Connection, method: &str, params: Value) -> Value {
    let response = request(client, 3, method, params);
    assert!(response.error.is_none(), "{method}: {:?}", response.error);
    response.result.unwrap()
}

pub(crate) fn at(client: &Connection, uri: &Uri, method: &str, line: u32, column: u32) -> Value {
    let params = json!({"textDocument": {"uri": uri}, "position": Position::new(line, column)});
    editor_result(client, method, params)
}

pub(crate) fn assert_errors(errors: &[Diagnostic], expected: &[(Range, &str)]) {
    assert_eq!(errors.len(), expected.len(), "{errors:?}");
    for (error, (range, part)) in errors.iter().zip(expected) {
        assert_eq!(error.source.as_deref(), Some("sqlws"));
        assert_eq!(error.severity, Some(DiagnosticSeverity::ERROR));
        assert_eq!(error.range, *range);
        assert!(error.message.contains(part), "{}", error.message);
    }
}

pub(crate) fn assert_unavailable(diagnostics: &[Diagnostic], expected: &str) {
    assert_eq!(diagnostics.len(), 1);
    let warning = &diagnostics[0];
    assert!(warning.message.starts_with("Check unavailable:"));
    assert!(warning.message.contains(expected));
    if expected.ends_with(" check") {
        assert!(warning.message.contains('2'));
        assert!(warning.message.contains("schema.toml"));
        assert!(warning.message.contains("query.sql"));
    }
    assert_eq!(warning.severity, Some(DiagnosticSeverity::WARNING));
    assert_eq!(warning.range.start, Position::new(0, 3));
}
