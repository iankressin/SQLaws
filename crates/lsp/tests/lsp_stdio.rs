#![cfg(test)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{RecvTimeoutError, unbounded};
use ls_types::DiagnosticSeverity;
use lsp_server::{Connection, Message, Notification, Request};
use serde_json::{Value, json};

#[path = "../src/tests/support.rs"]
mod support;

use support::{
    Project, SCHEMA, at, change_params, document, editor_open, exit, initialize, notify, published,
    range_of,
};

const TIMEOUT: Duration = Duration::from_secs(3);

struct Server(Child);

impl Server {
    fn spawn(stderr: Stdio) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sqlws-lsp"));
        Self(command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(stderr).spawn().unwrap())
    }

    fn wait(&mut self, timeout: Duration, hung: &str) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "{hung}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn connect(&mut self, init: Value) -> (Connection, JoinHandle<()>) {
        let mut input = self.0.stdin.take().unwrap();
        let mut output = BufReader::new(self.0.stdout.take().unwrap());
        let (sender, outgoing) = unbounded::<Message>();
        let (incoming, receiver) = unbounded();
        thread::spawn(move || outgoing.iter().for_each(|message| send(&mut input, message)));
        let reader = thread::spawn(move || {
            while !output.fill_buf().unwrap().is_empty() {
                let frame = Message::read(&mut output).unwrap().expect("incomplete LSP frame");
                incoming.send(frame).unwrap();
            }
        });
        let client = Connection { sender, receiver };
        assert_eq!(initialize(&client, init)["capabilities"]["positionEncoding"], "utf-16");
        (client, reader)
    }

    fn stop(mut self, client: Connection, reader: JoinHandle<()>) {
        exit(&client);
        drop(client.sender);
        let stray = client.receiver.recv_timeout(TIMEOUT);
        assert!(matches!(stray, Err(RecvTimeoutError::Disconnected)), "stray stdout");
        reader.join().unwrap();
        let status = self.wait(TIMEOUT, "server hung after exit");
        assert!(status.success(), "{status}");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn send(input: &mut ChildStdin, message: impl Into<Message>) {
    message.into().write(input).unwrap();
}

#[test]
fn broken_stdout_exits_with_stdin_open() {
    let mut server = Server::spawn(Stdio::null());
    drop(server.0.stdout.take());
    let mut stdin = server.0.stdin.take().unwrap();
    send(&mut stdin, Request::new(1.into(), "initialize".into(), json!({"capabilities": {}})));
    send(&mut stdin, Notification::new("initialized".into(), json!({})));
    send(&mut stdin, Request::new(2.into(), "shutdown".into(), ()));
    let hung = "server hung after stdout closed with stdin open";
    assert_eq!(server.wait(Duration::from_secs(2), hung).code(), Some(1));
}

#[test]
fn standalone_stdio() {
    let project = Project::new("stdio");
    project.write("schema.toml", SCHEMA);
    let invalid = "-- @law unique(order_id)\r\nSELECT 'é🦀', ) FROM orders";
    let query = project.write("query.sql", invalid);
    let uri = project.uri("query.sql");

    let mut server = Server::spawn(Stdio::inherit());
    let init = json!({
        "capabilities": {"workspace": {"inlayHint": {"refreshSupport": true}}},
        "initializationOptions": {"sqlwsPath": project.0.join("missing-sqlws")}
    });
    let (client, reader) = server.connect(init);
    editor_open(&client, &uri, invalid);
    let errors = published(&client, &uri, 1);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].severity, Some(DiagnosticSeverity::ERROR));
    assert_eq!(errors[0].range, range_of((1, 14), (1, 15)));
    assert!(errors[0].message.contains("SQL parse error"));
    let items = at(&client, &uri, "textDocument/completion", 0, 11);
    assert_eq!(items[0]["label"], "unique");

    let valid = "-- @law unique(order_id)\r\nSELECT order_id FROM orders";
    notify(&client, "textDocument/didChange", change_params(&uri, 2, valid));
    assert!(published(&client, &uri, 2).is_empty());
    fs::write(&query, valid).unwrap();
    notify(&client, "textDocument/didSave", document(&uri));
    assert!(published(&client, &uri, 2).is_empty());
    let warnings = published(&client, &uri, 2);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].severity, Some(DiagnosticSeverity::WARNING));
    assert!(warnings[0].message.starts_with("Check unavailable:"));
    assert!(warnings[0].message.contains("sqlwsPath"));

    assert_eq!(at(&client, &uri, "textDocument/completion", 0, 11), items);
    let hover = at(&client, &uri, "textDocument/hover", 0, 11);
    assert!(hover["contents"]["value"].as_str().unwrap().contains("-- @law unique(order_id)"));
    notify(&client, "textDocument/didClose", document(&uri));
    assert!(published(&client, &uri, 2).is_empty());
    server.stop(client, reader);
}
