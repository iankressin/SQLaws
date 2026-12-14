use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use ls_types::{Diagnostic, DiagnosticSeverity, Position, PublishDiagnosticsParams, Range, Uri};
use lsp_server::{Connection, Message, Notification, Request, Response};
use serde_json::{Value, json};
use sqlws_frontend::{
    TextSpan, check_sql_syntax, diagnostic_span, parse_schema_toml, parse_sql_directives,
    prepare_query,
};

use crate::diagnostics::{Analysis, analyze};
use crate::position::{offset, range};
use crate::schema::{SchemaState, resolve};
use crate::server::serve;
use crate::session::Session;

const URI: &str = "file:///query.sql";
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
    json!({"textDocument": {"uri": URI, "languageId": "sql", "version": 1, "text": "SELECT 1"}})
}

fn change(version: i32, text: &str) -> Value {
    json!({"textDocument": {"uri": URI, "version": version}, "contentChanges": [{"text": text}]})
}

fn diagnostics(client: &Connection, version: i32) -> Vec<Diagnostic> {
    let Message::Notification(note) = receive(client) else { panic!("expected diagnostics") };
    assert_eq!(note.method, "textDocument/publishDiagnostics");
    let params: PublishDiagnosticsParams = serde_json::from_value(note.params).unwrap();
    assert_eq!(params.uri.as_str(), URI);
    assert_eq!(params.version, Some(version));
    for diagnostic in &params.diagnostics {
        assert_eq!(diagnostic.source.as_deref(), Some("sqlws"));
        assert_eq!(diagnostic.severity, Some(DiagnosticSeverity::ERROR));
    }
    params.diagnostics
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
    let now = Instant::now();
    let uri: Uri = URI.parse().unwrap();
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
    session.save(serde_json::from_value(json!({"textDocument": {"uri": URI}})).unwrap(), now);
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
    notify(&client, "textDocument/didChange", change(2, VALID));
    let shutdown = Request::new(2.into(), "shutdown".to_owned(), Value::Null);
    client.sender.send(shutdown.into()).unwrap();
    notify(&client, "exit", Value::Null);

    let start = Instant::now();
    let mut now = start;
    crate::server::serve_with_clock(&server, || {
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
    session.save(serde_json::from_value(params).unwrap(), now);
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
    fs::write(project.0.join("child/schema.toml"), SCHEMA).unwrap();
    fs::write(&parent, "tables = [").unwrap();
    let now = start + Duration::from_millis(200);
    save(&mut session, &a, now);
    let updates = session.tick(now).unwrap();
    assert!(updates.iter().any(|p| p.uri == a && !p.diagnostics.is_empty()));
    assert!(updates.iter().all(|p| p.uri != b || p.diagnostics.is_empty()));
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
