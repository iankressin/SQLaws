use std::fs;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Output};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, bounded};
use ls_types::{Diagnostic, DiagnosticSeverity, Position, PublishDiagnosticsParams, Range, Uri};
use lsp_server::{Connection, Message, Notification, Request, Response};
use serde_json::{Value, json};
use sqlws_frontend::{
    TextSpan, check_sql_syntax, diagnostic_span, parse_schema_toml, parse_sql_directives,
    prepare_query,
};

use crate::check::{CheckError, CheckJob};
use crate::diagnostics::{Analysis, analyze};
use crate::position::{offset, range};
use crate::report::{FileReport, decode};
use crate::schema::{SchemaState, resolve};
use crate::server::serve;
use crate::session::{RevisionExhausted, Session, Trigger};
use crate::worker;

fn test_uri() -> Uri {
    let root = std::path::absolute(std::env::temp_dir())
        .unwrap()
        .join(format!("sqlws tests {}", std::process::id()));
    Uri::from_file_path(root.join("query.sql")).unwrap()
}

const SCHEMA: &str = r#"
[[tables]]
name = "orders"
columns = [{ name = "order_id", type = "int", nullable = false }]
"#;
const VALID: &str = "-- @law unique(order_id)\nSELECT order_id FROM orders";

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sqlws {name} {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn uri(&self, file: &str) -> Uri {
        Uri::from_file_path(self.0.join(file)).unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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
    json!({"textDocument": {"uri": test_uri(), "languageId": "sql", "version": 1, "text": "SELECT 1"}})
}

fn change(version: i32, text: &str) -> Value {
    json!({"textDocument": {"uri": test_uri(), "version": version}, "contentChanges": [{"text": text}]})
}

fn diagnostics(client: &Connection, version: i32) -> Vec<Diagnostic> {
    let issues = published(client, &test_uri(), version);
    for diagnostic in &issues {
        assert_eq!(diagnostic.source.as_deref(), Some("sqlws"));
        assert_eq!(diagnostic.severity, Some(DiagnosticSeverity::ERROR));
    }
    issues
}

fn live_client(schema: &Path) -> (Connection, thread::JoinHandle<()>) {
    let (server, client) = Connection::memory();
    let handle = thread::spawn(move || serve(&server).unwrap());
    let params = json!({"capabilities": {}, "initializationOptions": {"schemaPath": schema}});
    assert!(request(&client, 1, "initialize", params).error.is_none());
    notify(&client, "initialized", json!({}));
    notify(&client, "textDocument/didOpen", open());
    (client, handle)
}

fn shutdown(client: &Connection, handle: thread::JoinHandle<()>) {
    assert!(request(client, 2, "shutdown", Value::Null).error.is_none());
    notify(client, "exit", Value::Null);
    handle.join().unwrap();
}

#[test]
fn activation_and_recovery() {
    let project = Project::new("recovery");
    let path = project.0.join("schema.toml");
    fs::write(&path, SCHEMA).unwrap();
    let (client, handle) = live_client(&path);
    let typo = "-- 🦀\r\n-- comment\r\n-- @law not_null(ordr_id)\r\nSELECT order_id FROM orders";
    notify(&client, "textDocument/didChange", change(2, typo));
    let errors = diagnostics(&client, 2);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].range.start, Position::new(2, 3));
    assert!(errors[0].message.contains("ordr_id"));
    notify(&client, "textDocument/didChange", change(3, &typo.replace("ordr_id", "order_id")));
    assert!(diagnostics(&client, 3).is_empty());
    notify(&client, "textDocument/didChange", change(4, "-- @law bogus(id)\nSELECT )"));
    let errors = diagnostics(&client, 4);
    assert_eq!(errors[0].range, Range::new(Position::new(0, 3), Position::new(0, 17)));
    assert!(errors[0].message.contains("bogus"));
    notify(&client, "textDocument/didChange", change(5, "SELECT )"));
    assert!(diagnostics(&client, 5).is_empty());
    shutdown(&client, handle);
}

#[test]
fn missing_explicit_schema() {
    let project = Project::new("missing");
    let path = project.0.join("missing file.toml");
    let (client, handle) = live_client(&path);
    let malformed = "-- @law unique(order_id)\r\nSELECT 'é🦀', ) FROM orders";
    notify(&client, "textDocument/didChange", change(2, malformed));
    let errors = diagnostics(&client, 2);
    assert_eq!(errors[0].range, Range::new(Position::new(1, 14), Position::new(1, 15)));
    assert!(errors[0].message.contains("SQL parse error"));
    notify(&client, "textDocument/didChange", change(3, VALID));
    let errors = diagnostics(&client, 3);
    assert_eq!(errors[0].range.start, Position::new(0, 3));
    assert!(errors[0].message.contains(path.to_str().unwrap()));
    shutdown(&client, handle);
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
    assert_editor_capabilities(capabilities);
    notify(&client, "initialized", json!({}));

    notify(&client, "textDocument/didOpen", open());
    notify(&client, "textDocument/didChange", change(3, "SELECT 3"));
    notify(&client, "textDocument/didChange", change(2, "SELECT 2"));
    notify(&client, "textDocument/didChange", json!({"contentChanges": false}));
    let document = json!({"textDocument": {"uri": test_uri()}});
    notify(&client, "textDocument/didSave", document.clone());
    notify(&client, "textDocument/didClose", document);
    let Message::Notification(clear) = receive(&client) else { panic!("expected diagnostics") };
    assert_eq!(clear.method, "textDocument/publishDiagnostics");
    assert_eq!(clear.params, json!({"uri": test_uri(), "version": 3, "diagnostics": []}));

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
    let now = Instant::now();
    let uri: Uri = test_uri();
    session.open(serde_json::from_value(open()).unwrap(), now).unwrap();
    let first = session.documents[&uri].revision;
    session.change(serde_json::from_value(change(3, "SELECT 3")).unwrap(), now).unwrap();
    let replacement = &session.documents[&uri];
    assert_eq!(replacement.text, "SELECT 3");
    assert_eq!(replacement.version, 3);
    let current = replacement.revision;
    assert_ne!(current, first);

    let mut partial = change(4, "partial");
    partial["contentChanges"][0]["range"] = json!(Range::default());
    for ignored in [change(2, "stale"), change(3, "duplicate"), partial] {
        session.change(serde_json::from_value(ignored).unwrap(), now).unwrap();
        let unchanged = &session.documents[&uri];
        assert_eq!(unchanged.text, "SELECT 3");
        assert_eq!(unchanged.version, 3);
        assert_eq!(unchanged.revision, current);
    }
    save(&mut session, &uri, now);
    assert_eq!(session.documents[&uri].saved_revision, Some(current));
    session.close(&uri);
    assert!(!session.documents.contains_key(&uri));
    session.open(serde_json::from_value(open()).unwrap(), now).unwrap();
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
fn overdue_polls_allow_queued_edits_and_shutdown() {
    let project = Project::new("slow polls");
    let schema = project.0.join("schema.toml");
    fs::write(&schema, SCHEMA).unwrap();
    let (server, client) = Connection::memory();
    let params = json!({"capabilities": {}, "initializationOptions": {"schemaPath": schema}});
    let init = Request::new(1.into(), "initialize".to_owned(), params);
    client.sender.send(init.into()).unwrap();
    notify(&client, "initialized", json!({}));
    let mut buffer = open();
    buffer["textDocument"]["text"] = json!("-- @law unique(order_id)\nSELECT )");
    notify(&client, "textDocument/didOpen", buffer);
    let start = Instant::now();
    let mut now = start;
    let mut sent = 1;
    crate::server::serve_with_clock(&server, || {
        if sent == 1 && client.receiver.len() == 2 {
            notify(&client, "textDocument/didChange", change(2, VALID));
            sent = 2;
        } else if sent == 2 && client.receiver.len() == 3 {
            let shutdown = Request::new(2.into(), "shutdown".to_owned(), Value::Null);
            client.sender.send(shutdown.into()).unwrap();
            notify(&client, "exit", Value::Null);
            sent = 3;
        }
        now += Duration::from_secs(2);
        assert!(now < start + Duration::from_secs(30), "overdue polls starved queued messages");
        now
    })
    .unwrap();
    assert!(matches!(receive(&client), Message::Response(_)));
    assert_eq!(diagnostics(&client, 1).len(), 1);
    assert!(diagnostics(&client, 2).is_empty());
    let Message::Response(response) = receive(&client) else { panic!("expected shutdown") };
    assert_eq!(response.id, 2.into());
    assert_eq!(response.result, Some(Value::Null));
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

#[test]
fn quiet_buffers_and_invalid_placement() {
    let schema = SchemaState::Ready(parse_schema_toml(SCHEMA).unwrap());
    for text in [
        "SELECT )",
        "SELECT $$-- @law unique(id)$$",
        "/* outer /* -- @law */ */ SELECT )",
        "-- @owner\nSELECT )",
        "-- @la\nSELECT )",
        "-- @\nSELECT )",
    ] {
        let analysis = analyze(text, &schema);
        assert!(analysis.diagnostics.is_empty());
        assert!(analysis.check_input.is_none());
    }
    for text in ["SELECT 1\n-- @law unique(id)", "/* @bound 2 */ SELECT 1", "-- @bound 4\nSELECT 1"]
    {
        let analysis = analyze(text, &schema);
        assert_eq!(analysis.diagnostics.len(), 1);
        assert!(analysis.check_input.is_none());
    }
    let unsupported = analyze("-- @law unique(order_id)\nDELETE FROM orders", &schema);
    assert!(unsupported.diagnostics[0].message.contains("unsupported SQL construct"));
    let unlocated = analyze("-- @law unique(order_id)", &schema);
    assert_eq!(unlocated.diagnostics[0].range, Range::default());
}

#[test]
fn law_sites_preserve_duplicates() {
    let sql = "-- @bound 4\n-- @law unique(order_id)\n-- comment\n-- @law unique(order_id)\nSELECT order_id FROM orders";
    let schema = parse_schema_toml(SCHEMA).unwrap();
    let directives = parse_sql_directives(sql).unwrap();
    let spec = prepare_query(sql, &schema, None).unwrap().spec;
    let input = analyze(sql, &SchemaState::Ready(schema)).check_input.unwrap();
    assert_eq!(input.bound.get(), 4);
    assert_eq!(input.sites.len(), 2);
    assert_eq!(input.sites[0].label, input.sites[1].label);
    assert_eq!(input.sites[0].label, spec.laws[0].label);
    assert_eq!(input.sites[0].span.offset, sql.find("@law").unwrap());
    assert_eq!(input.sites[1].span.offset, sql.rfind("@law").unwrap());

    let mut extra = spec.clone();
    extra.laws.push(spec.laws[0].clone());
    let mut missing = spec.clone();
    missing.laws.pop();
    let mut mismatch = spec;
    mismatch.laws[1].label.law = sqlws_ir::LawName::new("not_null");
    for invalid in [extra, missing, mismatch] {
        let mut analysis = Analysis::scan(sql);
        analysis.bind(sql, &directives, invalid);
        assert!(analysis.check_input.is_none());
        assert_eq!(analysis.diagnostics.len(), 1);
        let warning = &analysis.diagnostics[0];
        assert_eq!(warning.severity, Some(DiagnosticSeverity::WARNING));
        assert!(warning.message.starts_with("Check unavailable"));
    }
}

impl Session {
    fn tick(&mut self, now: Instant) -> Result<Vec<PublishDiagnosticsParams>, RevisionExhausted> {
        self.apply_tick(self.plan(now, None).read())
    }

    fn next_check(
        &mut self,
        now: Instant,
    ) -> Result<Option<(CheckJob, Receiver<()>)>, RevisionExhausted> {
        while let Some((job, cancel)) = self.checks.next() {
            if self.dispatch(&job, self.plan(now, Some(&job.uri)).read())? {
                return Ok(Some((job, cancel)));
            }
        }
        Ok(None)
    }

    fn finish(
        &mut self,
        job: &CheckJob,
        result: Result<FileReport, CheckError>,
        now: Instant,
    ) -> Result<Option<PublishDiagnosticsParams>, RevisionExhausted> {
        self.complete(job, result, self.plan(now, Some(&job.uri)).read())
    }
}

fn open_buffer(session: &mut Session, uri: &Uri, text: &str, now: Instant) {
    let mut params = open();
    params["textDocument"]["uri"] = json!(uri);
    params["textDocument"]["text"] = json!(text);
    session.open(serde_json::from_value(params).unwrap(), now).unwrap();
}

fn edit(session: &mut Session, uri: &Uri, version: i32, text: &str, now: Instant) {
    let mut params = change(version, text);
    params["textDocument"]["uri"] = json!(uri);
    session.change(serde_json::from_value(params).unwrap(), now).unwrap();
}

fn save(session: &mut Session, uri: &Uri, now: Instant) {
    let params = json!({"textDocument": {"uri": uri}});
    session.save(serde_json::from_value(params).unwrap(), now).unwrap();
}

#[test]
fn per_buffer_debounce() {
    let project = Project::new("timers");
    let a = project.uri("a.sql");
    let b = project.uri("b.sql");
    let untitled = "untitled:///untitled.sql".parse().unwrap();
    let mut session = Session::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    for uri in [&a, &b, &untitled] {
        open_buffer(&mut session, uri, VALID, start);
    }
    assert_eq!(session.documents[&untitled].analysis.lines.len(), 1);
    edit(&mut session, &a, 2, "-- @law pre", at(100));
    assert_eq!(session.documents[&a].analysis.lines[0].span.len, 8);
    assert!(session.documents[&a].analysis.check_input.is_none());
    assert!(session.tick(at(149)).unwrap().is_empty());
    let ready = session.tick(at(150)).unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].uri, b);
    assert!(session.tick(at(249)).unwrap().is_empty());
    let ready = session.tick(at(250)).unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].uri, a);
    assert_eq!(ready[0].version, Some(2));
}

#[test]
fn save_refreshes_schema_and_flushes_pending_edit() {
    let project = Project::new("save");
    let a = project.uri("a.sql");
    let mut session = Session::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    open_buffer(&mut session, &a, VALID, start);
    let initial = session.tick(at(150)).unwrap();
    assert!(initial[0].diagnostics[0].message.contains("not found"));
    edit(&mut session, &a, 3, VALID, at(300));
    fs::write(project.0.join("a.sql"), VALID).unwrap();
    fs::write(project.0.join("schema.toml"), SCHEMA).unwrap();
    save(&mut session, &a, at(301));
    let ready = session.tick(at(301)).unwrap();
    assert_eq!(ready[0].uri, a);
    assert!(ready[0].diagnostics.is_empty());
    assert!(session.documents[&a].analysis.check_input.is_some());
    edit(&mut session, &a, 4, "-- @la", at(310));
    let document = &session.documents[&a];
    assert!(document.analysis.lines[0].kind.is_none());
    assert!(document.analysis.check_input.is_none());
    assert!(document.saved_revision.is_none());
    assert!(session.tick(at(460)).unwrap()[0].diagnostics.is_empty());
    assert!(session.documents[&a].analysis.check_input.is_none());
}

fn workspace(params: Value) -> Session {
    Session::initialize(serde_json::from_value(params).unwrap())
}

#[test]
fn schema_selection() {
    let project = Project::new("selection");
    let root = project.0.join("root");
    let nested = root.join("child");
    fs::create_dir_all(&nested).unwrap();
    let query = nested.join("query.sql");
    let parent_schema = root.join("schema.toml");
    let child_schema = nested.join("schema.toml");
    let override_path = project.0.join("schema.toml");
    fs::write(&override_path, SCHEMA).unwrap();
    assert_eq!(resolve(&query, &root, None), None);
    fs::write(&parent_schema, SCHEMA).unwrap();
    assert_eq!(resolve(&query, &root, None), Some(parent_schema));
    fs::write(&child_schema, SCHEMA).unwrap();
    assert_eq!(resolve(&query, &root, None), Some(child_schema));
    assert_eq!(resolve(&query, &root, Some(&override_path)), Some(override_path));
    assert_eq!(resolve(&query, &root, Some(Path::new("absent"))), Some(root.join("absent")));
}

#[test]
fn targeted_schema_refresh() {
    let project = Project::new("refresh");
    let root = project.0.join("root");
    let nested = root.join("child");
    fs::create_dir_all(&nested).unwrap();
    let child_schema = nested.join("schema.toml");
    fs::write(root.join("schema.toml"), SCHEMA).unwrap();
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("root")}));
    let a = project.uri("root/child/query.sql");
    let b = project.uri("root/other.sql");
    let start = Instant::now();
    let at = |sec| start + Duration::from_secs(sec);
    for uri in [&a, &b] {
        open_buffer(&mut session, uri, VALID, start);
    }
    let ready = session.tick(start + Duration::from_millis(150)).unwrap();
    assert_eq!(ready.len(), 2);
    assert!(ready.iter().all(|p| p.diagnostics.is_empty()));
    let mut previous = session.documents[&a].schema_revision;
    let other = session.documents[&b].schema_revision;
    fs::write(&child_schema, SCHEMA).unwrap();
    assert!(session.tick(start + Duration::from_millis(999)).unwrap().is_empty());
    let mut refresh = |sec| {
        let updates = session.tick(at(sec)).unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].uri, a);
        let current = session.documents[&a].schema_revision;
        assert_ne!(current, previous);
        previous = current;
        assert_eq!(session.documents[&b].schema_revision, other);
        updates.into_iter().next().unwrap().diagnostics
    };
    assert!(refresh(1).is_empty());
    fs::write(&child_schema, "tables = [").unwrap();
    let issue = &refresh(2)[0];
    assert!(issue.message.contains("TOML"));
    assert_eq!(issue.range, Range::new(Position::new(0, 3), Position::new(0, 24)));
    fs::remove_file(&child_schema).unwrap();
    assert!(refresh(3).is_empty());
    fs::write(root.join("schema.toml"), SCHEMA).unwrap();
    assert!(session.tick(at(4)).unwrap().is_empty());
}

#[test]
fn shared_schema_refresh_respects_pending_edits() {
    let project = Project::new("shared");
    let schema = project.0.join("schema.toml");
    fs::write(&schema, SCHEMA).unwrap();
    let mut session = Session::default();
    let a = project.uri("a.sql");
    let b = project.uri("b.sql");
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    for uri in [&a, &b] {
        open_buffer(&mut session, uri, VALID, start);
    }
    assert_eq!(session.tick(at(150)).unwrap().len(), 2);
    edit(&mut session, &a, 2, VALID, at(950));
    fs::write(&schema, "tables = [").unwrap();
    let ready = session.tick(at(1000)).unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].uri, b);
    assert!(ready[0].diagnostics[0].message.contains("TOML"));
    assert!(session.documents[&a].analysis.check_input.is_none());
    assert!(session.tick(at(1099)).unwrap().is_empty());
    let ready = session.tick(at(1100)).unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].uri, a);
    assert_eq!(ready[0].version, Some(2));
    assert!(ready[0].diagnostics[0].message.contains("TOML"));
    session.close(&a);
    session.close(&b);
    assert!(session.tick(at(2000)).unwrap().is_empty());
    assert!(session.deadline().is_none());
}

#[test]
fn saving_a_peer_never_applies_a_superseded_schema() {
    let project = Project::new("switch");
    fs::create_dir(project.0.join("child")).unwrap();
    let parent = project.0.join("schema.toml");
    fs::write(&parent, SCHEMA).unwrap();
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("")}));
    let a = project.uri("a.sql");
    let b = project.uri("child/b.sql");
    let start = Instant::now();
    for uri in [&a, &b] {
        open_buffer(&mut session, uri, VALID, start);
    }
    assert_eq!(session.tick(start + Duration::from_millis(150)).unwrap().len(), 2);
    let previous = session.documents[&b].schema_revision;
    fs::write(project.0.join("child/schema.toml"), SCHEMA).unwrap();
    fs::write(&parent, "tables = [").unwrap();
    let now = start + Duration::from_millis(200);
    save(&mut session, &a, now);
    let updates = session.tick(now).unwrap();
    assert!(updates.iter().any(|p| p.uri == a && !p.diagnostics.is_empty()));
    assert!(updates.iter().any(|p| p.uri == b && p.diagnostics.is_empty()));
    assert_eq!(session.documents[&b].schema_path, Some(project.0.join("child/schema.toml")));
    assert_ne!(session.documents[&b].schema_revision, previous);
    assert!(session.documents[&b].analysis.check_input.is_some());
}

#[test]
fn relative_schema_uses_deepest_workspace_folder() {
    let project = Project::new("roots");
    let root = project.0.join("child");
    fs::create_dir_all(root.join("queries")).unwrap();
    fs::write(root.join("schema.toml"), SCHEMA).unwrap();
    fs::write(project.0.join("custom.toml"), SCHEMA).unwrap();
    let mut session = workspace(json!({
        "capabilities": {}, "rootUri": project.uri(""),
        "workspaceFolders": [
            {"uri": project.uri("child"), "name": "child"},
            {"uri": project.uri(""), "name": "parent"}
        ],
        "initializationOptions": {"schemaPath": "custom.toml"}
    }));
    let uri = project.uri("child/queries/query.sql");
    let now = Instant::now();
    open_buffer(&mut session, &uri, VALID, now);
    let updates = session.tick(now + Duration::from_millis(150)).unwrap();
    let expected = root.join("custom.toml");
    assert!(updates[0].diagnostics[0].message.contains(expected.to_str().unwrap()));
    fs::create_dir(&expected).unwrap();
    save(&mut session, &uri, now + Duration::from_millis(151));
    let updates = session.tick(now + Duration::from_millis(151)).unwrap();
    assert!(updates[0].diagnostics[0].message.contains("read"));
    assert!(session.documents[&uri].analysis.check_input.is_none());
}

#[test]
fn external_query_uses_its_own_directory_unless_configured() {
    let project = Project::new("external");
    let root = project.0.join("root");
    let outside = project.0.join("outside");
    fs::create_dir_all(root.join("folder")).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(root.join("schema.toml"), SCHEMA).unwrap();
    fs::write(project.0.join("schema.toml"), SCHEMA).unwrap();
    let mut params = json!({
        "capabilities": {}, "rootUri": project.uri("root"),
        "workspaceFolders": [{"uri": project.uri("root/folder"), "name": "folder"}]
    });
    let uri = project.uri("outside/query.sql");
    let local = outside.join("schema.toml");
    let mut session = workspace(params.clone());
    let start = Instant::now();
    open_buffer(&mut session, &uri, VALID, start);
    let updates = session.tick(start + Duration::from_millis(150)).unwrap();
    assert_eq!(session.documents[&uri].schema_path.as_ref(), Some(&local));
    assert!(updates[0].diagnostics[0].message.contains(local.to_str().unwrap()));
    assert!(session.documents[&uri].analysis.check_input.is_none());
    fs::write(&local, SCHEMA).unwrap();
    let updates = session.tick(start + Duration::from_secs(1)).unwrap();
    assert!(updates[0].diagnostics.is_empty());

    params["initializationOptions"] = json!({"schemaPath": "configured.toml"});
    let mut configured = workspace(params);
    open_buffer(&mut configured, &uri, VALID, start);
    let updates = configured.tick(start + Duration::from_millis(150)).unwrap();
    let expected = root.join("configured.toml");
    assert_eq!(configured.documents[&uri].schema_path.as_ref(), Some(&expected));
    assert!(updates[0].diagnostics[0].message.contains(expected.to_str().unwrap()));
    assert!(configured.documents[&uri].analysis.check_input.is_none());
}

#[test]
fn save_resolves_transitive_schema_peers() {
    let project = Project::new("transitive");
    fs::create_dir_all(project.0.join("child/nested")).unwrap();
    let parent = project.0.join("schema.toml");
    let child = project.0.join("child/schema.toml");
    let nested = project.0.join("child/nested/schema.toml");
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("")}));
    let a = project.uri("a.sql");
    let b = project.uri("child/b.sql");
    let c = project.uri("child/nested/c.sql");
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    fs::write(&parent, SCHEMA).unwrap();
    for uri in [&a, &b] {
        open_buffer(&mut session, uri, VALID, start);
    }
    session.tick(at(150)).unwrap();
    fs::write(&child, SCHEMA).unwrap();
    open_buffer(&mut session, &c, VALID, at(200));
    session.tick(at(350)).unwrap();
    let paths =
        |session: &Session| [&a, &b, &c].map(|uri| session.documents[uri].schema_path.clone());
    let revisions =
        |session: &Session| [&a, &b, &c].map(|uri| session.documents[uri].schema_revision);
    assert_eq!(paths(&session), [Some(parent.clone()), Some(parent.clone()), Some(child.clone())]);
    let before = revisions(&session);

    fs::write(&child, "tables = [").unwrap();
    fs::write(&nested, SCHEMA).unwrap();
    save(&mut session, &a, at(400));
    let updates = session.tick(at(400)).unwrap();
    assert_eq!(paths(&session), [Some(parent), Some(child), Some(nested)]);
    let after = revisions(&session);
    assert_eq!(after[0], before[0]);
    assert_ne!(after[1], before[1]);
    assert_ne!(after[2], before[2]);
    assert_eq!(updates.len(), 3);
    assert!(session.documents[&b].analysis.diagnostics[0].message.contains("TOML"));
    assert!(session.documents[&c].analysis.check_input.is_some());
    assert!(session.tick(at(1000)).unwrap().is_empty());
    assert_eq!(revisions(&session), after);
}

fn checking_project(name: &str, text: &str) -> (Project, Session, Uri) {
    let project = Project::new(name);
    fs::write(project.0.join("schema.toml"), SCHEMA).unwrap();
    fs::write(project.0.join("query.sql"), text).unwrap();
    let uri = project.uri("query.sql");
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("")}));
    open_buffer(&mut session, &uri, text, Instant::now());
    (project, session, uri)
}

fn start_check(session: &mut Session, uri: &Uri) -> (CheckJob, Receiver<()>) {
    let now = Instant::now();
    save(session, uri, now);
    let updates = session.tick(now).unwrap();
    assert!(updates.iter().any(|p| p.uri == *uri && p.diagnostics.is_empty()));
    session.next_check(now).unwrap().unwrap()
}

fn output(code: u8, report: &Value) -> Output {
    #[cfg(unix)]
    let status = {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(i32::from(code) << 8)
    };
    #[cfg(windows)]
    let status = {
        use std::os::windows::process::ExitStatusExt;
        ExitStatus::from_raw(u32::from(code))
    };
    Output { status, stdout: serde_json::to_vec(report).unwrap(), stderr: Vec::new() }
}

fn proofs(job: &CheckJob) -> Value {
    let bound = job.input.bound;
    let results: Vec<_> = job
        .input
        .sites
        .iter()
        .map(|site| {
            json!({
                "label": site.label, "outcome": {"Proven": {"bound": bound, "uses": []}},
                "violation": null, "extra": 1
            })
        })
        .collect();
    let path = |path: &Path| path.to_str().unwrap().replace('\\', "/");
    json!({"schema": path(&job.schema_path), "files": [{
        "query": path(&job.query_path), "bound": bound, "results": results
    }]})
}

fn violation(job: &CheckJob) -> Value {
    let mut report = proofs(job);
    let result = &mut report["files"][0]["results"][0];
    result["outcome"] = json!({"Violated": {
        "counterexample": {"inputs": {}, "output": {"columns": ["order_id"], "rows": [
            {"cells": [{"Int": 0}]}, {"cells": [{"Int": 0}]}
        ]}},
        "witness": {"probe": 0, "row": {"cells": [{"Int": 0}, {"Int": 2}]}}
    }});
    result["violation"] = json!("order_id = 0: 2 rows");
    report
}

fn proven(job: &CheckJob) -> Result<FileReport, CheckError> {
    decode(&output(0, &proofs(job)), job)
}

#[test]
fn check_status_and_shape() {
    let sql = "-- @bound 4\n-- @law unique(order_id)\n-- @law unique(other)\n-- @law unique(other)\nSELECT order_id, order_id AS other FROM orders";
    let (_project, mut session, uri) = checking_project("report", sql);
    let (job, _cancel) = start_check(&mut session, &uri);
    let good = proofs(&job);
    assert_eq!(good["files"][0]["bound"], 4);
    let file = proven(&job).unwrap();
    assert_eq!(file.results.len(), 3);
    assert_eq!(file.results[1].label, file.results[2].label);
    let bad = violation(&job);
    let file = decode(&output(1, &bad), &job).unwrap();
    assert_eq!(file.results[0].violation.as_deref(), Some("order_id = 0: 2 rows"));
    assert!(matches!(decode(&output(2, &good), &job), Err(CheckError::Failed(_))));
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        let signal = Output { status: ExitStatus::from_raw(9), ..output(0, &good) };
        assert!(matches!(decode(&signal, &job), Err(CheckError::Failed(_))));
    }
    let malformed = Output { stdout: b"{".to_vec(), ..output(0, &good) };
    assert!(matches!(decode(&malformed, &job), Err(CheckError::Incompatible)));
    let reject = |code, value: &Value| {
        assert!(matches!(decode(&output(code, value), &job), Err(CheckError::Incompatible)));
    };
    reject(1, &good);
    reject(0, &bad);
    for (pointer, replacement) in [
        ("/schema", json!("other.toml")),
        ("/files/0/query", json!("other.sql")),
        ("/files/0/bound", json!(3)),
        ("/files/0/results/1/outcome/Proven/bound", json!(3)),
        ("/files/0/results/1/outcome", json!({"Unknown": {}})),
        ("/files/0/results/1/label/part_of", json!("other")),
        ("/files/0/results/1/violation", json!("unexpected")),
    ] {
        let mut changed = good.clone();
        *changed.pointer_mut(pointer).unwrap() = replacement;
        reject(0, &changed);
    }
    let mut missing = good.clone();
    missing["files"][0]["results"][0].as_object_mut().unwrap().remove("violation");
    reject(0, &missing);
    for value in [Value::Null, json!("   ")] {
        let mut empty = bad.clone();
        empty["files"][0]["results"][0]["violation"] = value;
        reject(1, &empty);
    }
    let mut swapped = good.clone();
    swapped["files"][0]["results"].as_array_mut().unwrap().swap(0, 1);
    reject(0, &swapped);
    for pointer in ["/files", "/files/0/results"] {
        let mut changed = good.clone();
        let array = changed.pointer_mut(pointer).unwrap().as_array_mut().unwrap();
        array.push(array[0].clone());
        reject(0, &changed);
        changed.pointer_mut(pointer).unwrap().as_array_mut().unwrap().truncate(0);
        reject(0, &changed);
    }
}

#[test]
fn malformed_counterexample_invalidates_neighboring_proofs() {
    let sql = format!("-- @law unique(order_id)\n{VALID}");
    let (_project, mut session, uri) = checking_project("row width", &sql);
    let (job, _cancel) = start_check(&mut session, &uri);
    let mut report = violation(&job);
    let example = "/files/0/results/0/outcome/Violated/counterexample";
    let input = json!({"columns": ["order_id"], "rows": [{"cells": ["Null"]}]});
    report.pointer_mut(example).unwrap()["inputs"]["public.orders"] = input;
    assert_eq!(decode(&output(1, &report), &job).unwrap().results.len(), 2);
    for table in ["inputs/public.orders", "output"] {
        for cells in [json!([]), json!(["Null", "Null"])] {
            let mut malformed = report.clone();
            let path = format!("{example}/{table}/rows/0/cells");
            *malformed.pointer_mut(&path).unwrap() = cells;
            assert!(matches!(decode(&output(1, &malformed), &job), Err(CheckError::Incompatible)));
        }
    }
}

#[test]
fn checker_resolution() {
    let (project, _, uri) = checking_project("resolution", VALID);
    let executable = |name: &str| project.0.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let default = executable("sqlws");
    let explicit = executable("custom checker");
    for file in [&default, &explicit] {
        fs::write(file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let resolve_command = |options: Value| {
        let mut session = workspace(json!({"capabilities": {}, "initializationOptions": options}));
        open_buffer(&mut session, &uri, VALID, Instant::now());
        let (job, _cancel) = start_check(&mut session, &uri);
        worker::command(&job, Some(project.0.as_os_str()))
    };
    let command = resolve_command(json!({"sqlwsPath": explicit})).unwrap();
    assert_eq!(command.get_program(), explicit);
    let schema = project.0.join("schema.toml");
    let query = project.0.join("query.sql");
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "check",
            "--schema",
            schema.to_str().unwrap(),
            "--format",
            "json",
            query.to_str().unwrap()
        ]
    );
    assert_eq!(resolve_command(json!({})).unwrap().get_program(), default);
    for invalid in [executable("absent"), PathBuf::from("sqlws")] {
        assert!(matches!(resolve_command(json!({"sqlwsPath": invalid})), Err(CheckError::Launch)));
    }
}

fn verify_replacement(session: &mut Session, a: &CheckJob, now: Instant) {
    assert!(session.next_check(now).unwrap().is_none());
    assert!(session.finish(a, Err(CheckError::Cancelled), now).unwrap().is_none());
    let (b, _cancel) = session.next_check(now).unwrap().unwrap();
    assert_ne!(a.id, b.id);
    assert!(session.finish(a, Err(CheckError::Launch), now).unwrap().is_none());
    let published = session.finish(&b, proven(&b), now).unwrap().unwrap();
    assert!(published.diagnostics.is_empty());
    let late = decode(&output(1, &violation(a)), a);
    assert!(session.finish(a, late, now).unwrap().is_none());
    let doc = &session.documents[&a.uri];
    assert!(doc.report.as_ref().unwrap().results[0].violation.is_none());
    assert!(doc.analysis.diagnostics.is_empty());
}

#[test]
fn discard_stale_checks() {
    enum Event {
        Reopen,
        Edit,
        Schema,
        Save,
    }
    let (project, mut session, uri) = checking_project("stale", VALID);
    for event in [Event::Reopen, Event::Edit, Event::Schema, Event::Save] {
        let (a, cancel) = start_check(&mut session, &uri);
        let now = Instant::now();
        match event {
            Event::Reopen => {
                let closed = session.close(&uri).unwrap();
                open_buffer(&mut session, &uri, VALID, now);
                assert_eq!(session.documents[&uri].version, closed.version);
                assert_ne!(session.documents[&uri].revision, closed.revision);
            }
            Event::Edit => {
                let text = format!("{VALID}\n");
                edit(&mut session, &uri, 2, &text, now);
                fs::write(project.0.join("query.sql"), text).unwrap();
            }
            Event::Schema => {
                fs::write(project.0.join("schema.toml"), format!("{SCHEMA}\n")).unwrap();
                session.tick(now + Duration::from_secs(2)).unwrap();
            }
            Event::Save => {}
        }
        assert_eq!(cancel.is_full(), !matches!(event, Event::Save));
        save(&mut session, &uri, now);
        session.tick(now).unwrap();
        cancel.try_recv().unwrap();
        verify_replacement(&mut session, &a, now);
    }
    let (job, cancel) = start_check(&mut session, &uri);
    assert!(session.documents[&uri].report.is_none());
    session.shutdown();
    cancel.try_recv().unwrap();
    assert!(session.finish(&job, proven(&job), Instant::now()).unwrap().is_none());
    assert!(session.next_check(Instant::now()).unwrap().is_none());
}

#[test]
fn blocked_check_keeps_serving_and_shutdown_cancels() {
    let (_project, _, uri) = checking_project("blocked", VALID);
    let (server, client) = Connection::memory();
    let (started, ready) = bounded(1);
    let (fail, failure) = bounded(1);
    let handle = thread::spawn(move || {
        crate::server::serve_with_worker(&server, Instant::now, |_, cancel| {
            started.send(()).unwrap();
            crossbeam_channel::select! {
                recv(cancel) -> signal => {
                    signal.unwrap();
                    Err(CheckError::Launch)
                }
                recv(failure) -> _ => Err(CheckError::Incompatible),
                default(Duration::from_secs(3)) => panic!("worker was not cancelled"),
            }
        })
        .unwrap();
    });
    request(&client, 1, "initialize", json!({"capabilities": {}}));
    notify(&client, "initialized", json!({}));
    let item = json!({"uri": uri, "languageId": "sql", "version": 1, "text": VALID});
    notify(&client, "textDocument/didOpen", json!({"textDocument": item}));
    let check = || {
        notify(&client, "textDocument/didSave", json!({"textDocument": {"uri": uri}}));
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        let Message::Notification(note) = receive(&client) else { panic!("expected diagnostics") };
        assert_eq!(note.params["diagnostics"], json!([]));
    };
    check();
    assert_eq!(request(&client, 3, "unknown", Value::Null).error.unwrap().code, -32601);
    check();
    fail.send(()).unwrap();
    let Message::Notification(note) = receive(&client) else { panic!("expected warning") };
    let update: PublishDiagnosticsParams = serde_json::from_value(note.params).unwrap();
    assert_unavailable(&update.diagnostics, "versions");
    check();
    shutdown(&client, handle);
    assert!(client.receiver.is_empty());
}

#[test]
fn recheck_disk_and_selected_schema_before_success_or_error() {
    let (project, mut session, _) = checking_project("delivery", VALID);
    fs::create_dir(project.0.join("child")).unwrap();
    let uri = project.uri("child/query.sql");
    let query = project.0.join("child/query.sql");
    let schema = project.0.join("child/schema.toml");
    let now = Instant::now();
    open_buffer(&mut session, &uri, VALID, now);
    for failed in [false, true] {
        for change in ["selection", "query", "schema"] {
            fs::write(&query, VALID.replace('\n', "\r\n")).unwrap();
            fs::write(project.0.join("schema.toml"), SCHEMA).unwrap();
            let (job, _cancel) = start_check(&mut session, &uri);
            match change {
                "selection" => fs::write(&schema, SCHEMA).unwrap(),
                "query" => fs::write(&query, VALID).unwrap(),
                _ => fs::write(project.0.join("schema.toml"), format!("{SCHEMA}\n")).unwrap(),
            }
            let result = if failed { Err(CheckError::Launch) } else { proven(&job) };
            assert!(session.finish(&job, result, now).unwrap().is_none());
            let doc = &session.documents[&uri];
            assert!(doc.report.is_none());
            assert!(doc.analysis.diagnostics.is_empty());
            if change == "selection" {
                assert_eq!(doc.schema_path.as_ref(), Some(&schema));
                fs::remove_file(&schema).unwrap();
            }
        }
    }
}

#[test]
fn only_latest_saved_job_waits_per_uri() {
    let (project, mut session, a) = checking_project("queue", VALID);
    let now = Instant::now();
    let b = project.uri("b.sql");
    let query = project.0.join("b.sql");
    open_buffer(&mut session, &b, VALID, now);
    let (first, _cancel) = start_check(&mut session, &a);
    for (version, trailing) in [(2, ""), (3, " "), (4, "\n")] {
        let text = format!("{VALID}{trailing}");
        fs::write(&query, &text).unwrap();
        edit(&mut session, &b, version, &text, now);
        save(&mut session, &b, now);
        session.tick(now).unwrap();
        assert!(session.next_check(now).unwrap().is_none());
    }
    session.finish(&first, proven(&first), now).unwrap();
    let (last, _cancel) = session.next_check(now).unwrap().unwrap();
    assert_eq!(last.uri, b);
    assert_eq!(last.revision, session.documents[&b].revision);
    session.finish(&last, proven(&last), now).unwrap();
    assert!(session.next_check(now).unwrap().is_none());
    edit(&mut session, &b, 5, VALID, now);
    assert!(session.documents[&b].report.is_none());
    session.request_check(&b, Trigger::Command(1.into()), now).unwrap();
    session.tick(now).unwrap();
    let error = session.responses.pop().unwrap().error.unwrap();
    assert_eq!(error.message, "Save the query before checking");
    assert!(session.next_check(now).unwrap().is_none());
    save(&mut session, &b, now);
    session.tick(now).unwrap();
    assert!(session.next_check(now).unwrap().is_none());
    fs::write(&query, VALID).unwrap();
    session.request_check(&b, Trigger::Command(2.into()), now).unwrap();
    session.tick(now).unwrap();
    assert!(session.responses.pop().unwrap().error.is_none());
    assert!(session.next_check(now).unwrap().is_some());
}

fn assert_unavailable(diagnostics: &[Diagnostic], expected: &str) {
    assert_eq!(diagnostics.len(), 1);
    let warning = &diagnostics[0];
    assert!(warning.message.starts_with("Check unavailable"));
    assert!(warning.message.contains(expected));
    if expected.ends_with(" check") {
        assert!(warning.message.contains('2'));
        assert!(warning.message.contains("schema.toml"));
        assert!(warning.message.contains("query.sql"));
    }
    assert_eq!(warning.severity, Some(DiagnosticSeverity::WARNING));
    assert_eq!(warning.range.start, Position::new(0, 3));
}

#[test]
fn non_file_saves_keep_only_local_help() {
    let (client, handle) = editor_client(&json!({}), |_| panic!("non-file query ran"));
    let uri = "untitled:///query.sql".parse().unwrap();
    editor_open(&client, &uri, VALID);
    notify(&client, "textDocument/didSave", json!({"textDocument": {"uri": uri}}));
    assert_eq!(actions(&client, &uri), json!([]));
    assert!(law_hover(&client, &uri, 0).contains("unique"));
    shutdown(&client, handle);
}

#[test]
fn bounded_reads_detect_growth_and_oversized_files() {
    use crate::schema::{read_limited, read_query, read_schemas};
    use std::io::ErrorKind;

    assert_eq!(read_limited(b"abcd".as_slice(), 4).unwrap(), b"abcd");
    assert_eq!(read_limited(b"abcde".as_slice(), 4), Err(ErrorKind::FileTooLarge));
    let project = Project::new("limits");
    let path = project.0.join("schema.toml");
    fs::File::create(&path).unwrap().set_len(64 * 1024 * 1024 + 1).unwrap();
    assert_eq!(read_schemas([path.as_path()].into())[&path], Err(ErrorKind::FileTooLarge));
    assert_eq!(read_query(&path, VALID.len()), Err(ErrorKind::FileTooLarge));
    fs::write(&path, "\r\n\r\n").unwrap();
    assert_eq!(read_query(&path, 2).unwrap(), "\r\n\r\n");
}

#[test]
fn skipped_saves_warn_once_clear_proofs_and_recover() {
    let (project, _, uri) = checking_project("skipped", VALID);
    let query = project.0.join("query.sql");
    let (client, handle) = editor_client(&json!({}), proven);
    editor_open(&client, &uri, VALID);
    let save = json!({"textDocument": {"uri": uri}});
    for failure in ["differs", "Cannot read", "notification"] {
        fs::write(&query, VALID).unwrap();
        notify(&client, "textDocument/didSave", save.clone());
        assert!(published(&client, &uri, 1).is_empty());
        assert!(published(&client, &uri, 1).is_empty());
        assert!(law_hover(&client, &uri, 0).contains("Proven"));
        let mut params = save.clone();
        match failure {
            "differs" => fs::write(&query, format!("{VALID}\n")).unwrap(),
            "Cannot read" => fs::remove_file(&query).unwrap(),
            _ => params["text"] = json!(format!("{VALID}\n")),
        }
        notify(&client, "textDocument/didSave", params);
        let expected = if failure == "notification" { "differs" } else { failure };
        assert_unavailable(&published(&client, &uri, 1), expected);
        assert!(!law_hover(&client, &uri, 0).contains("Proven"));
    }
    notify(&client, "textDocument/didSave", save);
    assert!(published(&client, &uri, 1).is_empty());
    assert!(published(&client, &uri, 1).is_empty());
    assert!(law_hover(&client, &uri, 0).contains("Proven"));
    shutdown(&client, handle);
}

#[cfg(unix)]
#[test]
fn fifo_inputs_do_not_block_diagnostics_or_requests() {
    use std::os::unix::fs::symlink;
    use std::process::Command;

    let project = Project::new("fifo");
    let fifo = project.0.join("pipe");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    let schema = project.0.join("schema.toml");
    symlink(&fifo, &schema).unwrap();
    let uri = project.uri("query.sql");
    let (server, client) = Connection::memory();
    let handle = thread::spawn(move || serve(&server).unwrap());
    request(&client, 1, "initialize", json!({"capabilities": {}}));
    notify(&client, "initialized", json!({}));
    editor_open(&client, &uri, VALID);
    let errors = published(&client, &uri, 1);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("Cannot read schema"));
    assert!(law_hover(&client, &uri, 0).contains("unique"));
    fs::remove_file(&schema).unwrap();
    fs::write(&schema, SCHEMA).unwrap();
    fs::rename(fifo, project.0.join("query.sql")).unwrap();
    notify(&client, "textDocument/didSave", json!({"textDocument": {"uri": uri}}));
    assert_unavailable(&published(&client, &uri, 1), "Cannot read");
    assert!(law_hover(&client, &uri, 0).contains("unique"));
    shutdown(&client, handle);
}

#[test]
fn unavailable_checker_warns_once_and_retries() {
    let (project, _, uri) = checking_project("retry", VALID);
    let missing = project.0.join("missing checker's binary");
    let mut session = workspace(json!({"capabilities": {}, "initializationOptions": {
        "sqlwsPath": missing
    }}));
    let now = Instant::now();
    open_buffer(&mut session, &uri, VALID, now);
    let quoted =
        if cfg!(windows) { "checker''s binary' check" } else { "checker'\\''s binary' check" };
    for expected in ["sqlwsPath", "versions", quoted] {
        let (job, cancel) = start_check(&mut session, &uri);
        assert_eq!(job.sqlws_path.as_ref(), Some(&missing));
        let result = match expected {
            "sqlwsPath" => worker::run(&job, &cancel),
            "versions" => decode(&output(0, &Value::Null), &job),
            _ => decode(&output(2, &Value::Null), &job),
        };
        let update = session.finish(&job, result, now).unwrap().unwrap();
        assert_unavailable(&update.diagnostics, expected);
        assert!(session.documents[&uri].report.is_none());
    }
    let (job, _cancel) = start_check(&mut session, &uri);
    let update = session.finish(&job, proven(&job), now).unwrap().unwrap();
    assert!(update.diagnostics.is_empty());
    assert!(session.documents[&uri].report.is_some());
}

#[cfg(unix)]
#[test]
fn oversized_checker_output_stops_the_child() {
    use std::os::unix::fs::PermissionsExt;
    let (project, mut session, uri) = checking_project("oversize", VALID);
    let stub = project.0.join("test checker");
    fs::write(&stub, "#!/bin/sh\nhead -c 67108865 /dev/zero\nexec /bin/sleep 5\n").unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
    let (mut job, cancel) = start_check(&mut session, &uri);
    job.sqlws_path = Some(stub);
    let (sent, received) = bounded(1);
    let handle = thread::spawn(move || sent.send(worker::run(&job, &cancel)));
    let result = received.recv_timeout(Duration::from_secs(3));
    session.shutdown();
    handle.join().unwrap().unwrap();
    let error = result.unwrap().unwrap_err();
    assert!(error.to_string().contains("64 MiB"));
}

#[cfg(unix)]
#[test]
fn checker_drains_both_pipes_and_reaps_on_cancellation() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let (project, mut session, uri) = checking_project("subprocess", VALID);
    let stub = project.0.join("test checker");
    fs::write(
        &stub,
        r#"#!/bin/sh
if [ -f "$6.json" ]; then
    /bin/cat "$6.json" >&2
    /bin/cat "$6.json"
    exit 1
fi
echo "$$" > "$6.pid"
exec /bin/sleep 5
"#,
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
    let (mut job, cancel) = start_check(&mut session, &uri);
    job.sqlws_path = Some(stub);
    let mut data = violation(&job);
    data["extra"] = json!("x".repeat(512 * 1024));
    let path = project.0.join("query.sql.json");
    fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
    let report = worker::run(&job, &cancel).unwrap();
    assert!(report.results[0].violation.is_some());
    fs::remove_file(path).unwrap();
    let pid_file = project.0.join("query.sql.pid");
    let handle = thread::spawn(move || worker::run(&job, &cancel));
    let deadline = Instant::now() + Duration::from_secs(3);
    let pid = loop {
        if let Ok(text) = fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    };
    session.close(&uri);
    assert!(matches!(handle.join().unwrap(), Err(CheckError::Cancelled)));
    let probe = Command::new("/bin/kill").arg("-0").arg(pid.to_string()).output().unwrap();
    assert!(!probe.status.success());
}

#[test]
fn a_read_before_a_new_save_or_reopen_cannot_validate_it() {
    let (project, mut session, uri) = checking_project("read race", VALID);
    let now = Instant::now();
    let path = project.0.join("query.sql");
    session.request_check(&uri, Trigger::Command(7.into()), now).unwrap();
    let obsolete = session.plan(now, None).read();
    fs::write(&path, format!("{VALID}\n")).unwrap();
    save(&mut session, &uri, now);
    let cancelled = session.responses.pop().unwrap();
    assert_eq!(cancelled.id, 7.into());
    assert!(cancelled.error.is_some());
    assert!(session.apply_tick(obsolete).unwrap().is_empty());
    assert!(session.next_check(now).unwrap().is_none());
    assert_unavailable(&session.tick(now).unwrap()[0].diagnostics, "differs");
    save(&mut session, &uri, now);
    let obsolete = session.plan(now, None).read();
    session.close(&uri);
    fs::write(&path, VALID).unwrap();
    open_buffer(&mut session, &uri, VALID, now);
    save(&mut session, &uri, now);
    assert!(session.apply_tick(obsolete).unwrap().is_empty());
    assert!(session.tick(now).unwrap()[0].diagnostics.is_empty());
    assert!(session.next_check(now).unwrap().is_some());
}

#[test]
fn ready_reply_makes_progress_under_continuous_client_traffic() {
    let (_project, mut session, uri) = checking_project("fairness", VALID);
    let (server, client) = Connection::memory();
    let (jobs, _pending) = bounded(1);
    let (completed, replies) = bounded(1);
    let mut worker = crate::server::Worker::new(jobs, replies).unwrap();
    let (job, _cancel) = start_check(&mut session, &uri);
    let result = proven(&job);
    completed.send((job, result)).unwrap();
    let now = Instant::now();
    let deadline = now + Duration::from_secs(3);
    while session.documents[&uri].report.is_none() {
        assert!(Instant::now() < deadline, "client messages starved the checker");
        notify(&client, "unrelated", Value::Null);
        let message =
            crate::server::receive(&server, &mut session, &mut || now, &mut worker).unwrap();
        assert!(matches!(message, Message::Notification(_)));
        thread::yield_now();
    }
    assert!(published(&client, &uri, 1).is_empty());
}

#[test]
fn queued_save_precedes_ready_check_reply() {
    let (_project, mut session, uri) = checking_project("priority", VALID);
    let (server, client) = Connection::memory();
    for success in [false, true] {
        let (jobs, _pending) = bounded(1);
        let (completed, replies) = bounded(1);
        let mut worker = crate::server::Worker::new(jobs, replies).unwrap();
        let (job, cancel) = start_check(&mut session, &uri);
        let result = if success { proven(&job) } else { Err(CheckError::Launch) };
        completed.send((job, result)).unwrap();
        notify(&client, "textDocument/didSave", json!({"textDocument": {"uri": uri}}));
        let message =
            crate::server::receive(&server, &mut session, &mut Instant::now, &mut worker).unwrap();
        let Message::Notification(save) = message else { panic!("expected queued save") };
        assert_eq!(save.method, "textDocument/didSave");
        assert!(client.receiver.is_empty());
        assert!(session.documents[&uri].report.is_none());
        let now = Instant::now();
        session.save(serde_json::from_value(save.params).unwrap(), now).unwrap();
        cancel.try_recv().unwrap();
        let (job, result) = worker.replies.try_recv().unwrap();
        assert!(session.finish(&job, result, now).unwrap().is_none());
        assert!(session.documents[&uri].analysis.diagnostics.is_empty());
    }
}

fn open_and_save(client: &Connection, uri: &Uri) {
    let item = json!({"uri": uri, "languageId": "sql", "version": 1, "text": VALID});
    notify(client, "textDocument/didOpen", json!({"textDocument": item}));
    notify(client, "textDocument/didSave", json!({"textDocument": {"uri": uri}}));
    let Message::Notification(note) = receive(client) else { panic!("expected diagnostics") };
    assert_eq!(note.params["uri"], json!(uri));
    assert_eq!(note.params["diagnostics"], json!([]));
}

#[test]
fn queued_checks_revalidate_inputs_before_dispatch() {
    let project = Project::new("dispatch");
    let files = ["a.sql", "b.sql", "c/query.sql", "d/sub/query.sql", "last.sql"];
    fs::create_dir(project.0.join("c")).unwrap();
    fs::create_dir_all(project.0.join("d/sub")).unwrap();
    for path in ["schema.toml", "c/schema.toml", "d/schema.toml"] {
        fs::write(project.0.join(path), SCHEMA).unwrap();
    }
    for file in files {
        fs::write(project.0.join(file), VALID).unwrap();
    }
    let (server, client) = Connection::memory();
    let (started, ready) = crossbeam_channel::unbounded();
    let (release, blocked) = bounded(1);
    let first = project.uri("a.sql");
    let now = Instant::now();
    let timeout = Duration::from_secs(3);
    let handle = thread::spawn(move || {
        crate::server::serve_with_worker(
            &server,
            || now,
            |job, _| {
                started.send(job.uri.clone()).unwrap();
                if job.uri == first {
                    blocked.recv_timeout(timeout).unwrap();
                }
                Err(CheckError::Cancelled)
            },
        )
        .unwrap();
    });
    request(&client, 1, "initialize", json!({"capabilities": {}, "rootUri": project.uri("")}));
    notify(&client, "initialized", json!({}));
    for file in files {
        open_and_save(&client, &project.uri(file));
    }
    assert_eq!(ready.recv_timeout(timeout).unwrap(), project.uri("a.sql"));
    assert!(ready.is_empty());
    fs::write(project.0.join("b.sql"), format!("{VALID} WHERE order_id = 1")).unwrap();
    fs::write(project.0.join("c/schema.toml"), format!("{SCHEMA}\n")).unwrap();
    fs::write(project.0.join("d/sub/schema.toml"), SCHEMA).unwrap();
    release.send(()).unwrap();
    let next = ready.recv_timeout(timeout).unwrap();
    let shutdown = Request::new(2.into(), "shutdown".to_owned(), Value::Null);
    client.sender.send(shutdown.into()).unwrap();
    notify(&client, "exit", Value::Null);
    handle.join().unwrap();
    assert_eq!(next, project.uri("last.sql"));
    assert!(ready.is_empty());
}

fn assert_editor_capabilities(capabilities: &Value) {
    assert_eq!(capabilities["completionProvider"]["triggerCharacters"], json!(["@", " "]));
    assert_eq!(capabilities["hoverProvider"], true);
    assert_eq!(capabilities["inlayHintProvider"], true);
    assert_eq!(capabilities["codeActionProvider"], true);
    assert_eq!(capabilities["executeCommandProvider"]["commands"], json!(["sqlws.check"]));
    let tokens = &capabilities["semanticTokensProvider"];
    assert_eq!(tokens["full"], true);
    assert_eq!(
        tokens["legend"]["tokenTypes"],
        json!(["keyword", "function", "variable", "parameter", "operator", "number"])
    );
}

fn editor_client(
    capabilities: &Value,
    run: impl Fn(&CheckJob) -> Result<FileReport, CheckError> + Send + 'static,
) -> (Connection, thread::JoinHandle<()>) {
    let (server, client) = Connection::memory();
    let now = Instant::now();
    let handle = thread::spawn(move || {
        crate::server::serve_with_worker(&server, || now, move |job, _| run(job)).unwrap();
    });
    let init = request(&client, 1, "initialize", json!({"capabilities": capabilities}));
    assert!(init.error.is_none());
    notify(&client, "initialized", json!({}));
    (client, handle)
}

fn editor_open(client: &Connection, uri: &Uri, text: &str) {
    let item = json!({"uri": uri, "languageId": "sql", "version": 1, "text": text});
    notify(client, "textDocument/didOpen", json!({"textDocument": item}));
}

fn editor_result(client: &Connection, method: &str, params: Value) -> Value {
    let response = request(client, 3, method, params);
    assert!(response.error.is_none(), "{method}: {:?}", response.error);
    response.result.unwrap()
}

fn at(client: &Connection, uri: &Uri, method: &str, line: u32, column: u32) -> Value {
    let params = json!({"textDocument": {"uri": uri}, "position": Position::new(line, column)});
    editor_result(client, method, params)
}

fn actions(client: &Connection, uri: &Uri) -> Value {
    let params = json!({
        "textDocument": {"uri": uri}, "range": Range::default(), "context": {"diagnostics": []}
    });
    editor_result(client, "textDocument/codeAction", params)
}

fn assert_plain_completions(items: &Value) {
    let items = items.as_array().unwrap();
    let mut names = items.iter().map(|item| item["label"].as_str().unwrap()).collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(names, ["preserves_count", "preserves_sum"]);
    for item in items {
        let range = Range::new(Position::new(0, 8), Position::new(0, 11));
        assert_eq!(item["textEdit"]["range"], json!(range));
        assert!(!item["textEdit"]["newText"].as_str().unwrap().contains('$'));
        assert_ne!(item["insertTextFormat"], 2);
        assert!(item["detail"].as_str().unwrap().contains('('));
    }
}

#[test]
fn assistance_while_typing() {
    let (client, handle) = editor_client(&json!({}), |_| panic!("typing started a check"));
    let uri = test_uri();
    editor_open(&client, &uri, VALID);
    let tokens = || {
        let params = json!({"textDocument": {"uri": uri}});
        let data = editor_result(&client, "textDocument/semanticTokens/full", params);
        serde_json::from_value::<ls_types::SemanticTokens>(data).unwrap().data
    };
    let data = tokens();
    let first = &data[0];
    let second = &data[1];
    assert_eq!((first.delta_line, first.delta_start, first.length), (0, 3, 4));
    assert_eq!(
        (second.delta_line, first.delta_start + second.delta_start, second.length),
        (0, 8, 6)
    );
    let edit = |version, text| notify(&client, "textDocument/didChange", change(version, text));
    let complete = |column| at(&client, &uri, "textDocument/completion", 0, column);
    edit(2, "SELECT '-- @law unique(id)'\n-- @law unique(id)");
    assert!(tokens().is_empty());
    assert_eq!(complete(15), json!([]));
    assert_eq!(at(&client, &uri, "textDocument/hover", 1, 9), Value::Null);
    edit(3, "-- @");
    assert_eq!(actions(&client, &uri), json!([]));
    let heads = complete(4);
    assert_eq!(heads[0]["label"], "@law");
    assert_eq!(heads[1]["label"], "@bound");
    edit(4, "-- @law pre");
    assert_plain_completions(&complete(11));
    edit(5, "-- @law pre(order_id)");
    let existing = complete(11);
    for item in existing.as_array().unwrap() {
        assert_eq!(item["textEdit"]["newText"], item["label"]);
    }
    assert_eq!(existing.as_array().unwrap().len(), 2);
    assert_eq!(complete(13), json!([]));
    edit(6, "-- @bound 3");
    assert_eq!(complete(10), json!([]));
    let bound = at(&client, &uri, "textDocument/hover", 0, 4);
    assert!(bound["contents"]["value"].as_str().unwrap().contains("positive"));
    shutdown(&client, handle);
}

#[test]
fn ordered_tokens_across_long_unicode_headers() {
    let text = "-- 🦀\r\n-- @law unique(\"🦀\")\r\n".repeat(1_000);
    let mut session = Session::default();
    let uri = test_uri();
    open_buffer(&mut session, &uri, &text, Instant::now());
    let tokens = crate::tokens::tokens(&session.documents[&uri]);
    assert_eq!(tokens.data.len(), 3_000);
    assert_eq!(tokens.data[0].delta_line, 1);
    for line in tokens.data.chunks_exact(3).skip(1) {
        assert_eq!((line[0].delta_line, line[0].delta_start), (2, 3));
        assert_eq!((line[1].delta_line, line[1].delta_start), (0, 5));
        assert_eq!((line[2].delta_start, line[2].length), (7, 4));
    }
}

#[test]
fn snippets_and_utf16_tokens() {
    let caps =
        json!({"textDocument": {"completion": {"completionItem": {"snippetSupport": true}}}});
    let (client, handle) = editor_client(&caps, |_| panic!("typing started a check"));
    let uri = test_uri();
    let text =
        "-- 🦀\r\n-- @law preX\r\n-- @law unique(\"🦀\", nulls_distinct = true)\r\n-- @bound 12";
    editor_open(&client, &uri, text);
    let items = at(&client, &uri, "textDocument/completion", 1, 11);
    let sum = items.as_array().unwrap().iter().find(|i| i["label"] == "preserves_sum").unwrap();
    assert_eq!(sum["insertTextFormat"], 2);
    assert_eq!(
        sum["textEdit"]["newText"],
        "preserves_sum(${1:orders}.${2:amount} -> ${3:total_amount})"
    );
    assert_eq!(
        sum["textEdit"]["range"],
        json!(Range::new(Position::new(1, 8), Position::new(1, 12)))
    );
    let params = json!({"textDocument": {"uri": uri}});
    let tokens = editor_result(&client, "textDocument/semanticTokens/full", params);
    let data: Vec<u32> = serde_json::from_value(tokens["data"].clone()).unwrap();
    let encoded = data.chunks(5).collect::<Vec<_>>();
    assert_eq!(
        encoded,
        [
            [1, 3, 4, 0, 0],
            [0, 5, 4, 1, 0],
            [1, 3, 4, 0, 0],
            [0, 5, 6, 1, 0],
            [0, 7, 4, 2, 0],
            [0, 6, 14, 3, 0],
            [0, 15, 1, 4, 0],
            [0, 2, 4, 0, 0],
            [1, 3, 6, 0, 0],
            [0, 7, 2, 5, 0],
        ]
    );
    notify(&client, "textDocument/didChange", change(2, "-- @law pre (orders)"));
    let items = at(&client, &uri, "textDocument/completion", 0, 11);
    assert_eq!(items.as_array().unwrap().len(), 2);
    assert_eq!(items[0]["textEdit"]["newText"], items[0]["label"]);
    shutdown(&client, handle);
}

const WORKED: &str = "-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id";

const WORKED_SCHEMA: &str = r#"[[tables]]
name = "orders"
columns = [
  { name = "order_id", type = "int", nullable = false },
  { name = "amount", type = "int", nullable = false },
]

[[tables]]
name = "payments"
columns = [
  { name = "payment_id", type = "int", nullable = false },
  { name = "order_id", type = "int", nullable = false },
]

[[axioms]]
kind = "unique"
table = "orders"
columns = ["order_id"]
"#;

fn worked_report(job: &CheckJob) -> Result<FileReport, CheckError> {
    let mut report = violation(job);
    let results = &mut report["files"][0]["results"];
    results[0]["outcome"]["Violated"]["counterexample"]["inputs"]["public.orders"] = json!({
        "columns": ["order_id", "amount"], "rows": [{"cells": [{"Int": 0}, {"Int": 1}]}]
    });
    results[2]["outcome"] = results[0]["outcome"].clone();
    results[2]["violation"] = json!("SUM(total_amount) = -3, SUM(public.orders.amount) = -2");
    decode(&output(1, &report), job)
}

fn published(client: &Connection, uri: &Uri, version: i32) -> Vec<Diagnostic> {
    let Message::Notification(note) = receive(client) else { panic!("expected diagnostics") };
    assert_eq!(note.method, "textDocument/publishDiagnostics");
    let params: PublishDiagnosticsParams = serde_json::from_value(note.params).unwrap();
    assert_eq!(params.uri.as_str(), uri.as_str());
    assert_eq!(params.version, Some(version));
    params.diagnostics
}

fn refresh(client: &Connection) {
    let Message::Request(request) = receive(client) else { panic!("expected inlay refresh") };
    assert_eq!(request.method, "workspace/inlayHint/refresh");
    client.sender.send(Response::new_ok(request.id, ()).into()).unwrap();
}

fn hints(client: &Connection, uri: &Uri, end: Position) -> Value {
    let range = Range::new(Position::default(), end);
    let params = json!({"textDocument": {"uri": uri}, "range": range});
    editor_result(client, "textDocument/inlayHint", params)
}

fn law_hover(client: &Connection, uri: &Uri, line: u32) -> String {
    let hover = at(client, uri, "textDocument/hover", line, 10);
    hover["contents"]["value"].as_str().unwrap().to_owned()
}

fn assert_worked_results(client: &Connection, uri: &Uri) -> Value {
    let errors = published(client, uri, 1);
    assert_eq!(errors.iter().map(|d| d.range.start.line).collect::<Vec<_>>(), [0, 2]);
    assert_eq!(errors[0].message, "order_id = 0: 2 rows");
    assert_eq!(errors[1].message, "SUM(total_amount) = -3, SUM(public.orders.amount) = -2");
    assert!(errors.iter().all(|d| d.severity == Some(DiagnosticSeverity::ERROR)));
    refresh(client);
    let end = Position::new(5, 0);
    let proof = hints(client, uri, end);
    assert_eq!(proof.as_array().unwrap().len(), 1);
    assert_eq!(proof[0]["position"], json!(Position::new(1, 26)));
    assert!(proof[0]["label"].as_str().unwrap().contains("3 rows/table"));
    assert_eq!(hints(client, uri, Position::new(1, 25)), json!([]));
    let hover = at(client, uri, "textDocument/hover", 0, 10);
    assert_eq!(hover["contents"]["kind"], "markdown");
    for part in [
        "nulls_distinct",
        "-- @law unique(order_id)",
        "order_id = 0: 2 rows",
        "public.orders",
        "Query output",
    ] {
        assert!(hover["contents"]["value"].as_str().unwrap().contains(part), "{part}");
    }
    proof
}

#[test]
fn per_law_ui() {
    let (project, _, uri) = checking_project("per law", WORKED);
    fs::write(project.0.join("schema.toml"), WORKED_SCHEMA).unwrap();
    let caps = json!({
        "workspace": {"inlayHint": {"refreshSupport": true}},
        "textDocument": {"hover": {"contentFormat": ["markdown", "plaintext"]}}
    });
    let (release, blocked) = bounded(1);
    let (client, handle) = editor_client(&caps, move |job| {
        blocked.recv_timeout(Duration::from_secs(3)).unwrap();
        worked_report(job)
    });
    editor_open(&client, &uri, WORKED);
    let action = actions(&client, &uri);
    assert_eq!(
        action,
        json!([{
            "title": "SQLWS — Check saved query", "command": "sqlws.check", "arguments": [uri]
        }])
    );
    let execute = json!({"command": "sqlws.check", "arguments": [uri]});
    assert_eq!(editor_result(&client, "workspace/executeCommand", execute), Value::Null);
    assert!(published(&client, &uri, 1).is_empty());
    let pending = law_hover(&client, &uri, 0);
    assert!(pending.contains("nulls_distinct"));
    assert!(!pending.contains("Query output"));
    assert_eq!(hints(&client, &uri, Position::new(5, 0)), json!([]));
    release.send(()).unwrap();
    let proof = assert_worked_results(&client, &uri);
    let end = Position::new(5, 0);
    let mut update = change(1, VALID);
    update["textDocument"]["uri"] = json!(uri);
    notify(&client, "textDocument/didChange", update.clone());
    assert_eq!(hints(&client, &uri, end), proof);
    update["textDocument"]["version"] = json!(2);
    notify(&client, "textDocument/didChange", update);
    assert!(published(&client, &uri, 2).is_empty());
    refresh(&client);
    assert_eq!(hints(&client, &uri, end), json!([]));
    assert_eq!(law_hover(&client, &uri, 0), pending);
    shutdown(&client, handle);
}

#[test]
fn duplicate_laws_without_refresh() {
    let text = format!("-- @bound 1\r\n-- @law unique(order_id)\r\n-- 🦀\r\n{VALID}");
    let (_project, _, uri) = checking_project("duplicate UI", &text);
    let (client, handle) =
        editor_client(&json!({}), |job| decode(&output(1, &violation(job)), job));
    editor_open(&client, &uri, &text);
    notify(&client, "textDocument/didSave", json!({"textDocument": {"uri": uri}}));
    assert!(published(&client, &uri, 1).is_empty());
    let errors = published(&client, &uri, 1);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].range.start, Position::new(1, 3));
    let hover = at(&client, &uri, "textDocument/hover", 1, 10);
    assert_eq!(hover["contents"]["kind"], "plaintext");
    assert!(hover["contents"]["value"].as_str().unwrap().contains("Query output"));
    let second = law_hover(&client, &uri, 3);
    assert!(second.contains("1 row/table"));
    assert!(!second.contains("Query output"));
    let proof = hints(&client, &uri, Position::new(4, 0));
    assert_eq!(proof[0]["position"], json!(Position::new(3, 24)));
    assert!(proof[0]["label"].as_str().unwrap().contains("1 row/table"));
    shutdown(&client, handle);
}

#[test]
fn proof_refresh_on_recheck_and_close() {
    let (_project, _, uri) = checking_project("recheck UI", VALID);
    let caps = json!({"workspace": {"inlayHint": {"refreshSupport": true}}});
    let (release, blocked) = bounded(1);
    let (client, handle) = editor_client(&caps, move |job| {
        blocked.recv_timeout(Duration::from_secs(3)).unwrap();
        proven(job)
    });
    let document = json!({"textDocument": {"uri": uri}});
    editor_open(&client, &uri, VALID);
    for retry in [false, true] {
        notify(&client, "textDocument/didSave", document.clone());
        assert!(published(&client, &uri, 1).is_empty());
        if retry {
            refresh(&client);
        }
        assert_eq!(hints(&client, &uri, Position::new(1, 0)), json!([]));
        assert!(!law_hover(&client, &uri, 0).contains("rows/table"));
        release.send(()).unwrap();
        assert!(published(&client, &uri, 1).is_empty());
        refresh(&client);
        assert!(law_hover(&client, &uri, 0).contains("3 rows/table"));
    }
    notify(&client, "textDocument/didClose", document);
    assert!(published(&client, &uri, 1).is_empty());
    refresh(&client);
    editor_open(&client, &uri, VALID);
    assert_eq!(hints(&client, &uri, Position::new(1, 0)), json!([]));
    shutdown(&client, handle);
}

#[test]
fn check_command_requires_one_open_saved_query() {
    let (client, handle) = editor_client(&json!({}), |_| panic!("invalid check ran"));
    let uri: Uri = test_uri();
    editor_open(&client, &uri, "SELECT 1");
    assert_eq!(actions(&client, &uri), json!([]));
    let execute = |command, args| {
        let params = json!({"command": command, "arguments": args});
        request(&client, 4, "workspace/executeCommand", params).error.unwrap()
    };
    for args in
        [json!([]), json!([uri]), json!([uri, uri]), json!(["file:///closed.sql"]), json!([1])]
    {
        assert_eq!(execute("sqlws.check", args).code, -32602);
    }
    let (_project, _, other) = checking_project("unsaved", VALID);
    editor_open(&client, &other, WORKED);
    assert_eq!(execute("other", json!([other])).code, -32602);
    assert_eq!(execute("sqlws.check", json!([other])).message, "Save the query before checking");
    assert_eq!(published(&client, &other, 1).len(), 1);
    shutdown(&client, handle);
}
