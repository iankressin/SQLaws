#![cfg(test)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, bounded};
use ls_types::{Diagnostic, DiagnosticSeverity, Position, PublishDiagnosticsParams, Range, Uri};
use lsp_server::{Message, Notification, Request, Response};
use serde_json::{Value, json};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn broken_stdout_exits_with_stdin_open() {
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_sqlws-lsp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    drop(server.0.stdout.take());
    let mut stdin = server.0.stdin.take().unwrap();
    let initialize = Request::new(1.into(), "initialize".into(), json!({"capabilities": {}}));
    Message::Request(initialize).write(&mut stdin).unwrap();
    Message::Notification(Notification::new("initialized".into(), json!({})))
        .write(&mut stdin)
        .unwrap();
    Message::Request(Request::new(2.into(), "shutdown".into(), ())).write(&mut stdin).unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            assert_eq!(status.code(), Some(1));
            return;
        }
        assert!(Instant::now() < deadline, "server hung after stdout closed with stdin open");
        thread::sleep(Duration::from_millis(10));
    }
}

const TIMEOUT: Duration = Duration::from_secs(3);

struct Project(PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Client {
    server: Server,
    input: ChildStdin,
    output: Receiver<Option<Message>>,
}

impl Client {
    fn start(project: &Project) -> Self {
        let mut server = Server(
            Command::new(env!("CARGO_BIN_EXE_sqlws-lsp"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let input = server.0.stdin.take().unwrap();
        let mut stdout = BufReader::new(server.0.stdout.take().unwrap());
        let (sender, output) = bounded(1);
        thread::spawn(move || {
            while !stdout.fill_buf().unwrap().is_empty() {
                let frame = Message::read(&mut stdout).unwrap().expect("incomplete LSP frame");
                sender.send(Some(frame))?;
            }
            sender.send(None)
        });
        let mut client = Self { server, input, output };
        let init = json!({
            "capabilities": {"workspace": {"inlayHint": {"refreshSupport": true}}},
            "initializationOptions": {"sqlwsPath": project.0.join("missing-sqlws")}
        });
        let result = client.request(1, "initialize", init);
        assert_eq!(result["capabilities"]["positionEncoding"], "utf-16");
        client.notify("initialized", json!({}));
        client
    }

    fn receive(&mut self) -> Message {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let message = self.output.recv_deadline(deadline).unwrap().expect("unexpected EOF");
            let Message::Request(request) = message else { return message };
            assert_eq!(request.method, "workspace/inlayHint/refresh");
            Message::Response(Response::new_ok(request.id, ())).write(&mut self.input).unwrap();
        }
    }

    fn request(&mut self, id: i32, method: &str, params: Value) -> Value {
        let request = Request::new(id.into(), method.to_owned(), params);
        Message::Request(request).write(&mut self.input).unwrap();
        let Message::Response(response) = self.receive() else { panic!("expected {method} reply") };
        assert_eq!(response.id, id.into());
        assert!(response.error.is_none(), "{response:?}");
        response.result.unwrap_or_default()
    }

    fn notify(&mut self, method: &str, params: Value) {
        let note = Notification::new(method.to_owned(), params);
        Message::Notification(note).write(&mut self.input).unwrap();
    }

    fn diagnostics(&mut self, uri: &Uri, version: i32) -> Vec<Diagnostic> {
        let Message::Notification(note) = self.receive() else { panic!("expected diagnostics") };
        assert_eq!(note.method, "textDocument/publishDiagnostics");
        let params: PublishDiagnosticsParams = serde_json::from_value(note.params).unwrap();
        assert_eq!(params.uri, *uri);
        assert_eq!(params.version, Some(version));
        params.diagnostics
    }

    fn shutdown(mut self) {
        assert_eq!(self.request(5, "shutdown", Value::Null), Value::Null);
        self.notify("exit", Value::Null);
        drop(self.input);
        assert!(self.output.recv_timeout(TIMEOUT).unwrap().is_none(), "stray stdout");
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.server.0.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                return;
            }
            assert!(Instant::now() < deadline, "server hung after exit");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn standalone_stdio() {
    let temp = std::path::absolute(std::env::temp_dir()).unwrap();
    let dir = temp.join(format!("sqlws stdio {}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let project = Project(dir);
    let query = project.0.join("query.sql");
    let uri = Uri::from_file_path(&query).unwrap();
    let schema = r#"[[tables]]
name = "orders"
columns = [{ name = "order_id", type = "int", nullable = false }]
"#;
    fs::write(project.0.join("schema.toml"), schema).unwrap();
    let invalid = "-- @law unique(order_id)\r\nSELECT 'é🦀', ) FROM orders";
    fs::write(&query, invalid).unwrap();

    let mut client = Client::start(&project);
    let open = json!({
        "textDocument": {"uri": uri, "languageId": "sql", "version": 1, "text": invalid}
    });
    client.notify("textDocument/didOpen", open);
    let errors = client.diagnostics(&uri, 1);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].severity, Some(DiagnosticSeverity::ERROR));
    assert_eq!(errors[0].range, Range::new(Position::new(1, 14), Position::new(1, 15)));
    assert!(errors[0].message.contains("SQL parse error"));
    let law = json!({"textDocument": {"uri": uri}, "position": Position::new(0, 11)});
    let items = client.request(2, "textDocument/completion", law.clone());
    assert_eq!(items[0]["label"], "unique");

    let valid = "-- @law unique(order_id)\r\nSELECT order_id FROM orders";
    let change =
        json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": valid}]});
    client.notify("textDocument/didChange", change);
    assert!(client.diagnostics(&uri, 2).is_empty());
    fs::write(&query, valid).unwrap();
    let document = json!({"textDocument": {"uri": uri}});
    client.notify("textDocument/didSave", document.clone());
    assert!(client.diagnostics(&uri, 2).is_empty());
    let warnings = client.diagnostics(&uri, 2);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].severity, Some(DiagnosticSeverity::WARNING));
    assert!(warnings[0].message.starts_with("Check unavailable:"));
    assert!(warnings[0].message.contains("sqlwsPath"));

    assert_eq!(client.request(3, "textDocument/completion", law.clone()), items);
    let hover = client.request(4, "textDocument/hover", law);
    assert!(hover["contents"]["value"].as_str().unwrap().contains("-- @law unique(order_id)"));
    client.notify("textDocument/didClose", document);
    assert!(client.diagnostics(&uri, 2).is_empty());
    client.shutdown();
}
