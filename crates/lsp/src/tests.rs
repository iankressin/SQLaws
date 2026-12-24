use std::fs;
use std::io::ErrorKind;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
#[cfg(windows)]
use std::os::windows::process::ExitStatusExt;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
use std::process::{ExitStatus, Output};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, bounded};
use ls_types::{DiagnosticSeverity, Position, PublishDiagnosticsParams, Range, Uri};
use lsp_server::{Connection, Message, Response};
use serde_json::{Value, json};
use sqlws_frontend::{TextSpan, parse_schema_toml, parse_sql_directives, prepare_query};

use crate::check::{CheckError, CheckJob, References};
use crate::diagnostics::{Analysis, analyze};
use crate::help::code_block;
use crate::position::{offset, range};
use crate::report::{FileReport, decode};
use crate::results::counterexample_text;
use crate::schema::{SchemaState, read_limited, read_query, read_schemas, resolve};
use crate::server::{Worker, serve, serve_with_worker};
use crate::session::{Session, Trigger};
use crate::worker;

mod session;
mod support;

use support::{
    Project, SCHEMA, assert_errors, assert_unavailable, at, change_params, document, editor_open,
    editor_result, exit, initialize, notify, open_params, published, range_of, receive, request,
    send_request,
};

const VALID: &str = "-- @law unique(order_id)\nSELECT order_id FROM orders";

type CheckResult = Result<FileReport, CheckError>;

fn test_uri() -> Uri {
    let temp = std::path::absolute(std::env::temp_dir()).unwrap();
    let dir = format!("sqlws tests {}", std::process::id());
    Uri::from_file_path(temp.join(dir).join("query.sql")).unwrap()
}

fn clock() -> impl Fn(u64) -> Instant {
    let start = Instant::now();
    move |ms| start + Duration::from_millis(ms)
}

fn error_code(client: &Connection, id: i32, method: &str, params: Value) -> i32 {
    request(client, id, method, params).error.unwrap().code
}

fn connect(
    init: Value,
    run_server: impl FnOnce(&Connection) + Send + 'static,
) -> (Connection, JoinHandle<()>) {
    let (server, client) = Connection::memory();
    let handle = thread::spawn(move || run_server(&server));
    initialize(&client, init);
    (client, handle)
}

fn editor_client(
    capabilities: &Value,
    run: impl Fn(&CheckJob) -> CheckResult + Send + 'static,
) -> (Connection, JoinHandle<()>) {
    let now = Instant::now();
    connect(json!({"capabilities": capabilities}), move |server| {
        serve_with_worker(server, || now, move |job, _| run(job)).unwrap();
    })
}

fn shutdown(client: &Connection, handle: JoinHandle<()>) {
    exit(client);
    handle.join().unwrap();
}

fn actions(client: &Connection, uri: &Uri) -> Value {
    let params = json!({
        "textDocument": {"uri": uri}, "range": Range::default(), "context": {"diagnostics": []}
    });
    editor_result(client, "textDocument/codeAction", params)
}

fn refresh(client: &Connection) {
    let Message::Request(request) = receive(client) else { panic!("expected inlay refresh") };
    assert_eq!(request.method, "workspace/inlayHint/refresh");
    client.sender.send(Response::new_ok(request.id, ()).into()).unwrap();
}

fn hints(client: &Connection, uri: &Uri, end: Position) -> Value {
    let params =
        json!({"textDocument": {"uri": uri}, "range": Range::new(Position::default(), end)});
    editor_result(client, "textDocument/inlayHint", params)
}

fn law_hover(client: &Connection, uri: &Uri, line: u32) -> String {
    let hover = at(client, uri, "textDocument/hover", line, 10);
    hover["contents"]["value"].as_str().unwrap().to_owned()
}

type EditStep<'a> = (&'a str, &'a [(Range, &'a str)]);

fn assert_edits(schema: &Path, steps: &[EditStep]) {
    let init = json!({"capabilities": {}, "initializationOptions": {"schemaPath": schema}});
    let (client, handle) = connect(init, |server| serve(server).unwrap());
    let uri = test_uri();
    editor_open(&client, &uri, "SELECT 1");
    for (version, (text, expected)) in (2..).zip(steps) {
        notify(&client, "textDocument/didChange", change_params(&uri, version, text));
        assert_errors(&published(&client, &uri, version), expected);
    }
    shutdown(&client, handle);
}

#[test]
fn activation_and_recovery() {
    let project = Project::new("recovery");
    let typo = "-- 🦀\r\n-- comment\r\n-- @law not_null(ordr_id)\r\nSELECT order_id FROM orders";
    let fixed = typo.replace("ordr_id", "order_id");
    let steps: &[EditStep] = &[
        (typo, &[(range_of((2, 3), (2, 25)), "ordr_id")]),
        (&fixed, &[]),
        ("-- @law bogus(id)\nSELECT )", &[(range_of((0, 3), (0, 17)), "bogus")]),
        ("SELECT )", &[]),
    ];
    assert_edits(&project.write("schema.toml", SCHEMA), steps);
}

#[test]
fn missing_explicit_schema() {
    let project = Project::new("missing");
    let path = project.0.join("missing file.toml");
    let malformed = "-- @law unique(order_id)\r\nSELECT 'é🦀', ) FROM orders";
    let steps: &[EditStep] = &[
        (malformed, &[(range_of((1, 14), (1, 15)), "SQL parse error")]),
        (VALID, &[(range_of((0, 3), (0, 24)), path.to_str().unwrap())]),
    ];
    assert_edits(&path, steps);
}

#[test]
fn session_lifecycle() {
    let (server, client) = Connection::memory();
    let handle = thread::spawn(move || serve(&server));
    assert_eq!(error_code(&client, 1, "initialize", json!({"capabilities": 42})), -32602);
    let init = request(&client, 2, "initialize", json!({"capabilities": {}}));
    let token_types = ["keyword", "function", "variable", "parameter", "operator", "number"];
    let legend = json!({"tokenTypes": token_types, "tokenModifiers": []});
    let capabilities = json!({
        "positionEncoding": "utf-16", "hoverProvider": true, "inlayHintProvider": true,
        "codeActionProvider": true, "executeCommandProvider": {"commands": ["sqlws.check"]},
        "textDocumentSync": {"openClose": true, "change": 1, "save": true},
        "completionProvider": {"triggerCharacters": ["@", " "]},
        "semanticTokensProvider": {"full": true, "legend": legend},
    });
    assert_eq!(init.result.unwrap()["capabilities"], capabilities);
    notify(&client, "initialized", json!({}));
    let uri = test_uri();
    editor_open(&client, &uri, "SELECT 1");
    notify(&client, "textDocument/didChange", change_params(&uri, 3, "SELECT 3"));
    notify(&client, "textDocument/didChange", change_params(&uri, 2, "SELECT 2"));
    notify(&client, "textDocument/didChange", json!({"contentChanges": false}));
    notify(&client, "textDocument/didSave", document(&uri));
    notify(&client, "textDocument/didClose", document(&uri));
    let Message::Notification(clear) = receive(&client) else { panic!("expected diagnostics") };
    assert_eq!(clear.method, "textDocument/publishDiagnostics");
    assert_eq!(clear.params, json!({"uri": uri, "version": 3, "diagnostics": []}));
    assert_eq!(error_code(&client, 3, "unknown", Value::Null), -32601);
    assert_eq!(error_code(&client, 4, "shutdown", json!({"unexpected": true})), -32602);
    assert_eq!(request(&client, 5, "shutdown", Value::Null).result, Some(Value::Null));
    notify(&client, "exit", Value::Null);
    handle.join().unwrap().unwrap();
    let (server, client) = Connection::memory();
    notify(&client, "exit", Value::Null);
    assert!(serve(&server).is_err());
}

#[test]
fn versioned_buffers() {
    let mut session = Session::default();
    let now = Instant::now();
    let uri = test_uri();
    let state = |session: &Session| {
        let document = &session.documents[&uri];
        (document.text.clone(), document.version, document.revision)
    };
    open_buffer(&mut session, &uri, "SELECT 1", now);
    let first = session.documents[&uri].revision;
    edit(&mut session, &uri, 3, "SELECT 3", now);
    let (text, version, current) = state(&session);
    assert_eq!((text.as_str(), version), ("SELECT 3", 3));
    assert_ne!(current, first);
    let mut partial = change_params(&uri, 4, "partial");
    partial["contentChanges"][0]["range"] = json!(Range::default());
    for ignored in [change_params(&uri, 2, "stale"), change_params(&uri, 3, "duplicate"), partial] {
        session.change(serde_json::from_value(ignored).unwrap(), now).unwrap();
        assert_eq!(state(&session), (text.clone(), version, current));
    }
    session.close(&uri);
    assert!(!session.documents.contains_key(&uri));
    open_buffer(&mut session, &uri, "SELECT 1", now);
    assert!(![first, current].contains(&session.documents[&uri].revision));
}

#[test]
fn overdue_polls_allow_queued_edits_and_shutdown() {
    let project = Project::new("slow polls");
    let schema = project.write("schema.toml", SCHEMA);
    let (server, client) = Connection::memory();
    let params = json!({"capabilities": {}, "initializationOptions": {"schemaPath": schema}});
    send_request(&client, 1, "initialize", params);
    notify(&client, "initialized", json!({}));
    let uri = test_uri();
    editor_open(&client, &uri, "-- @law unique(order_id)\nSELECT )");
    let start = Instant::now();
    let mut now = start;
    let mut sent = 1;
    let overdue_clock = || {
        if sent == 1 && client.receiver.len() == 2 {
            notify(&client, "textDocument/didChange", change_params(&uri, 2, VALID));
            sent = 2;
        } else if sent == 2 && client.receiver.len() == 3 {
            send_request(&client, 2, "shutdown", Value::Null);
            notify(&client, "exit", Value::Null);
            sent = 3;
        }
        now += Duration::from_secs(2);
        assert!(now < start + Duration::from_secs(30), "overdue polls starved queued messages");
        now
    };
    serve_with_worker(&server, overdue_clock, worker::run).unwrap();
    assert!(matches!(receive(&client), Message::Response(_)));
    assert_errors(&published(&client, &uri, 1), &[(range_of((1, 7), (1, 8)), "SQL parse error")]);
    assert!(published(&client, &uri, 2).is_empty());
    let Message::Response(response) = receive(&client) else { panic!("expected shutdown") };
    assert_eq!((response.id, response.result), (2.into(), Some(Value::Null)));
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
        ("-- @law unique(order_id)\r\nSELECT 'é🦀', ) FROM orders", 43, Position::new(1, 14)),
    ] {
        let span = TextSpan { offset: byte, len: 0 };
        assert_eq!(range(input, span), Some(Range::new(position, position)));
        assert_eq!(offset(input, position), Some(byte));
    }
    assert_eq!(range(text, TextSpan { offset: 2, len: 7 }), Some(range_of((0, 1), (1, 1))));
    assert_eq!(offset("", Position::new(0, 1)), Some(0));
    for (line, column, byte) in
        [(0, 4, Some(6)), (1, u32::MAX, Some(9)), (0, 2, None), (2, 0, None)]
    {
        assert_eq!(offset(text, Position::new(line, column)), byte);
    }
    for (start, len) in [(1, 1), (2, 1), (7, 0), (8, 2), (10, 0), (1, usize::MAX)] {
        assert_eq!(range(text, TextSpan { offset: start, len }), None);
    }
}

#[test]
fn counterexample_hover() {
    let row = json!({"cells": [
        "Null", {"Text": "NULL"}, {"Numeric": "12345678901234567890.123456789"},
        {"Timestamp": "2026-11-01 10:11:12.5"}, {"TimestampTz": "2026-11-01 10:11:12.5+00"}
    ]});
    let example = serde_json::from_value(json!({
        "inputs": {
            "public.payments": {"columns": ["id"], "rows": []},
            "public.orders": {"columns": ["note\tx"], "rows": [
                {"cells": [{"Text": "a\nb\t\"quoted\""}]}
            ]}
        },
        "output": {"columns": ["a", "b", "c", "d", "e"], "rows": [row, row]}
    }))
    .unwrap();
    let text = counterexample_text(&example);
    let line = "NULL\t\"NULL\"\t12345678901234567890.123456789\t2026-11-01 10:11:12.5\t2026-11-01 10:11:12.5+00";
    assert_eq!(
        text,
        format!(
            "public.orders\nnote\\tx\n\"a\\nb\\t\\\"quoted\\\"\"\n\npublic.payments\nid\n(empty)\n\nQuery output\na\tb\tc\td\te\n{line}\n{line}"
        )
    );
}

#[test]
fn counterexample_cannot_close_markdown_fence() {
    let content = "order_id\n````\n[link](x)";
    assert_eq!(code_block(content, ""), format!("`````\n{content}\n`````"));
}

#[test]
fn quiet_buffers_and_invalid_placement() {
    let schema = SchemaState::Ready(parse_schema_toml(SCHEMA).unwrap());
    for (text, count) in [
        ("SELECT )", 0),
        ("SELECT $$-- @law unique(id)$$", 0),
        ("/* outer /* -- @law */ */ SELECT )", 0),
        ("-- @owner\nSELECT )", 0),
        ("-- @la\nSELECT )", 0),
        ("-- @\nSELECT )", 0),
        ("SELECT 1\n-- @law unique(id)", 1),
        ("/* @bound 2 */ SELECT 1", 1),
        ("-- @bound 4\nSELECT 1", 1),
    ] {
        let analysis = analyze(text, &schema, &References::default());
        assert_eq!(analysis.diagnostics.len(), count, "{text}");
        assert!(analysis.check_input.is_none());
    }
    let unsupported =
        analyze("-- @law unique(order_id)\nDELETE FROM orders", &schema, &References::default());
    assert!(unsupported.diagnostics[0].message.contains("unsupported SQL construct"));
    let unlocated = analyze("-- @law unique(order_id)", &schema, &References::default());
    assert_eq!(unlocated.diagnostics[0].range, Range::default());
}

#[test]
fn law_sites_preserve_duplicates() {
    let sql = "-- @bound 4\n-- @law unique(order_id)\n-- comment\n-- @law unique(order_id)\nSELECT order_id FROM orders";
    let schema = parse_schema_toml(SCHEMA).unwrap();
    let directives = parse_sql_directives(sql).unwrap();
    let spec = prepare_query(sql, &schema, None).unwrap().spec;
    let input =
        analyze(sql, &SchemaState::Ready(schema), &References::default()).check_input.unwrap();
    assert_eq!(input.bound.get(), 4);
    let labels = input.sites.iter().map(|site| &site.label).collect::<Vec<_>>();
    assert_eq!(labels, [&spec.laws[0].label, &spec.laws[0].label]);
    let offsets = input.sites.iter().map(|site| site.span.offset).collect::<Vec<_>>();
    assert_eq!(offsets, [sql.find("@law").unwrap(), sql.rfind("@law").unwrap()]);
    let mut extra = spec.clone();
    extra.laws.push(spec.laws[0].clone());
    let mut missing = spec.clone();
    missing.laws.pop();
    let mut mismatch = spec;
    mismatch.laws[1].label.law = sqlws_ir::LawName::new("not_null");
    for invalid in [extra, missing, mismatch] {
        let mut analysis = Analysis::scan(sql);
        analysis.bind(sql, &directives, invalid, input.output.clone());
        assert!(analysis.check_input.is_none());
        assert_unavailable(&analysis.diagnostics, "");
    }
}

impl Session {
    fn tick(&mut self, now: Instant) -> Vec<PublishDiagnosticsParams> {
        let mut updates = self.apply_tick(self.plan(now, None).read()).unwrap();
        while self.deadline().is_some_and(|due| due <= now) {
            updates.extend(self.apply_tick(self.plan(now, None).read()).unwrap());
        }
        updates
    }

    fn next_check(&mut self, now: Instant) -> Option<(CheckJob, Receiver<()>)> {
        while let Some((job, cancel)) = self.checks.next() {
            if self.dispatch(&job, self.plan(now, Some(&job.uri)).read()).unwrap() {
                return Some((job, cancel));
            }
        }
        None
    }

    fn finish(
        &mut self,
        job: &CheckJob,
        result: CheckResult,
        now: Instant,
    ) -> Option<PublishDiagnosticsParams> {
        self.complete(job, result, self.plan(now, Some(&job.uri)).read()).unwrap()
    }
}

fn workspace(params: Value) -> Session {
    Session::initialize(serde_json::from_value(params).unwrap())
}

fn open_buffer(session: &mut Session, uri: &Uri, text: &str, now: Instant) {
    session.open(serde_json::from_value(open_params(uri, text)).unwrap(), now).unwrap();
}

fn open_all(session: &mut Session, uris: &[&Uri], now: Instant) {
    for uri in uris {
        open_buffer(session, uri, VALID, now);
    }
}

fn edit(session: &mut Session, uri: &Uri, version: i32, text: &str, now: Instant) {
    let params = serde_json::from_value(change_params(uri, version, text)).unwrap();
    session.change(params, now).unwrap();
}

fn save(session: &mut Session, uri: &Uri, now: Instant) {
    session.save(serde_json::from_value(document(uri)).unwrap(), now).unwrap();
}

fn single(mut updates: Vec<PublishDiagnosticsParams>, uri: &Uri) -> PublishDiagnosticsParams {
    assert_eq!(updates.len(), 1);
    let update = updates.remove(0);
    assert_eq!(update.uri, *uri);
    update
}

#[test]
fn per_buffer_debounce() {
    let project = Project::new("timers");
    let (a, b) = (project.uri("a.sql"), project.uri("b.sql"));
    let untitled = "untitled:///untitled.sql".parse().unwrap();
    let mut session = Session::default();
    let at = clock();
    open_all(&mut session, &[&a, &b, &untitled], at(0));
    assert_eq!(session.documents[&untitled].analysis.lines.len(), 1);
    edit(&mut session, &a, 2, "-- @law pre", at(100));
    assert_eq!(session.documents[&a].analysis.lines[0].span.len, 8);
    assert!(session.documents[&a].analysis.check_input.is_none());
    assert!(session.tick(at(149)).is_empty());
    single(session.tick(at(150)), &b);
    assert!(session.tick(at(249)).is_empty());
    assert_eq!(single(session.tick(at(250)), &a).version, Some(2));
}

#[test]
fn save_refreshes_schema_and_flushes_pending_edit() {
    let project = Project::new("save");
    let a = project.uri("a.sql");
    let mut session = Session::default();
    let at = clock();
    open_buffer(&mut session, &a, VALID, at(0));
    assert!(session.tick(at(150))[0].diagnostics[0].message.contains("not found"));
    edit(&mut session, &a, 3, VALID, at(300));
    project.write("a.sql", VALID);
    project.write("schema.toml", SCHEMA);
    save(&mut session, &a, at(301));
    assert!(single(session.tick(at(301)), &a).diagnostics.is_empty());
    assert!(session.documents[&a].analysis.check_input.is_some());
    edit(&mut session, &a, 4, "-- @la", at(310));
    let document = &session.documents[&a];
    assert!(document.analysis.lines[0].kind.is_none());
    assert!(document.analysis.check_input.is_none());
    assert!(session.tick(at(460))[0].diagnostics.is_empty());
    assert!(session.documents[&a].analysis.check_input.is_none());
}

#[test]
fn schema_selection() {
    let project = Project::new("selection");
    let root = project.0.join("root");
    let query = root.join("child").join("query.sql");
    let override_path = project.write("schema.toml", SCHEMA);
    assert_eq!(resolve(&query, &root, None), None);
    let parent_schema = project.write("root/schema.toml", SCHEMA);
    assert_eq!(resolve(&query, &root, None), Some(parent_schema));
    let child_schema = project.write("root/child/schema.toml", SCHEMA);
    assert_eq!(resolve(&query, &root, None), Some(child_schema));
    assert_eq!(resolve(&query, &root, Some(&override_path)), Some(override_path));
    assert_eq!(resolve(&query, &root, Some(Path::new("absent"))), Some(root.join("absent")));
}

#[test]
fn bounded_reads_detect_growth_and_oversized_files() {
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
fn targeted_schema_refresh() {
    let project = Project::new("refresh");
    project.write("root/schema.toml", SCHEMA);
    let child_schema = project.0.join("root/child/schema.toml");
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("root")}));
    let (a, b) = (project.uri("root/child/query.sql"), project.uri("root/other.sql"));
    let at = clock();
    open_all(&mut session, &[&a, &b], at(0));
    let ready = session.tick(at(150));
    assert_eq!(ready.len(), 2);
    assert!(ready.iter().all(|p| p.diagnostics.is_empty()));
    let mut previous = session.documents[&a].schema_revision;
    let other = session.documents[&b].schema_revision;
    project.write("root/child/schema.toml", SCHEMA);
    assert!(session.tick(at(999)).is_empty());
    let mut refresh = |ms| {
        let update = single(session.tick(at(ms)), &a);
        let current = session.documents[&a].schema_revision;
        assert_ne!(current, previous);
        previous = current;
        assert_eq!(session.documents[&b].schema_revision, other);
        update.diagnostics
    };
    assert!(refresh(1000).is_empty());
    fs::write(&child_schema, "tables = [").unwrap();
    let issue = &refresh(2000)[0];
    assert!(issue.message.contains("TOML"));
    assert_eq!(issue.range, range_of((0, 3), (0, 24)));
    fs::remove_file(&child_schema).unwrap();
    assert!(refresh(3000).is_empty());
    project.write("root/schema.toml", SCHEMA);
    assert!(session.tick(at(4000)).is_empty());
}

#[test]
fn changing_dialect_rescans_names_catalogs_and_directives_in_open_documents() {
    let project = Project::new("dialect");
    let setup = format!("{SCHEMA}\n[session]\ndialect='presto'\ncatalog='store'\nschema='sales'");
    let schema = project.write("schema.toml", &setup);
    let query = project.uri("offers.sql");
    let sql = "-- @law not_null(ORDER_ID)\nSELECT ORDER_ID FROM store.sales.orders";
    let mut session = Session::default();
    let at = clock();
    open_buffer(&mut session, &query, sql, at(0));
    assert!(single(session.tick(at(150)), &query).diagnostics.is_empty());
    assert!(session.documents[&query].analysis.check_input.is_some());
    fs::write(&schema, SCHEMA).unwrap();
    let errors = single(session.tick(at(1000)), &query).diagnostics;
    assert_errors(&errors, &[(range_of((1, 21), (1, 39)), "catalog-qualified")]);
    assert!(session.documents[&query].analysis.check_input.is_none());
    fs::write(&schema, setup).unwrap();
    assert!(single(session.tick(at(2000)), &query).diagnostics.is_empty());
    edit(&mut session, &query, 2, &sql.replace("store", "other"), at(2100));
    let errors = single(session.tick(at(2250)), &query).diagnostics;
    assert_errors(&errors, &[(range_of((1, 21), (1, 26)), "cross-catalog")]);
    fs::write(&schema, SCHEMA).unwrap();
    session.tick(at(3000));
    let quoted = "SELECT $$\n-- @law not_null(order_id)\n$$ AS note FROM orders";
    edit(&mut session, &query, 3, quoted, at(3100));
    session.tick(at(3250));
    let doc = &session.documents[&query];
    assert!(!doc.annotated());
    assert!(doc.analysis.diagnostics.is_empty());
}

#[test]
fn shared_schema_refresh_respects_pending_edits() {
    let project = Project::new("shared");
    let schema = project.write("schema.toml", SCHEMA);
    let mut session = Session::default();
    let (a, b) = (project.uri("a.sql"), project.uri("b.sql"));
    let at = clock();
    open_all(&mut session, &[&a, &b], at(0));
    assert_eq!(session.tick(at(150)).len(), 2);
    edit(&mut session, &a, 2, VALID, at(950));
    fs::write(&schema, "tables = [").unwrap();
    assert!(single(session.tick(at(1000)), &b).diagnostics[0].message.contains("TOML"));
    assert!(session.documents[&a].analysis.check_input.is_none());
    assert!(session.tick(at(1099)).is_empty());
    let ready = single(session.tick(at(1100)), &a);
    assert_eq!(ready.version, Some(2));
    assert!(ready.diagnostics[0].message.contains("TOML"));
    session.close(&a);
    session.close(&b);
    assert!(session.tick(at(2000)).is_empty());
    assert!(session.deadline().is_none());
}

#[test]
fn saving_a_peer_never_applies_a_superseded_schema() {
    let project = Project::new("switch");
    let parent = project.write("schema.toml", SCHEMA);
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("")}));
    let (a, b) = (project.uri("a.sql"), project.uri("child/b.sql"));
    let at = clock();
    open_all(&mut session, &[&a, &b], at(0));
    assert_eq!(session.tick(at(150)).len(), 2);
    let previous = session.documents[&b].schema_revision;
    let child = project.write("child/schema.toml", SCHEMA);
    fs::write(&parent, "tables = [").unwrap();
    save(&mut session, &a, at(200));
    let updates = session.tick(at(200));
    assert!(updates.iter().any(|p| p.uri == a && !p.diagnostics.is_empty()));
    assert!(updates.iter().any(|p| p.uri == b && p.diagnostics.is_empty()));
    let document = &session.documents[&b];
    assert_eq!(document.schema_path, Some(child));
    assert_ne!(document.schema_revision, previous);
    assert!(document.analysis.check_input.is_some());
}

#[test]
fn relative_schema_uses_deepest_workspace_folder() {
    let project = Project::new("roots");
    let root = project.0.join("child");
    project.write("child/schema.toml", SCHEMA);
    project.write("custom.toml", SCHEMA);
    let mut session = workspace(json!({
        "capabilities": {}, "rootUri": project.uri(""),
        "workspaceFolders": [
            {"uri": project.uri("child"), "name": "child"},
            {"uri": project.uri(""), "name": "parent"}
        ],
        "initializationOptions": {"schemaPath": "custom.toml"}
    }));
    let uri = project.uri("child/queries/query.sql");
    let at = clock();
    open_buffer(&mut session, &uri, VALID, at(0));
    let expected = root.join("custom.toml");
    assert!(session.tick(at(150))[0].diagnostics[0].message.contains(expected.to_str().unwrap()));
    fs::create_dir(&expected).unwrap();
    save(&mut session, &uri, at(151));
    assert!(session.tick(at(151))[0].diagnostics[0].message.contains("read"));
    assert!(session.documents[&uri].analysis.check_input.is_none());
}

#[test]
fn external_query_uses_its_own_directory_unless_configured() {
    let project = Project::new("external");
    let (root, outside) = (project.0.join("root"), project.0.join("outside"));
    fs::create_dir_all(root.join("folder")).unwrap();
    project.write("root/schema.toml", SCHEMA);
    project.write("schema.toml", SCHEMA);
    let mut params = json!({
        "capabilities": {}, "rootUri": project.uri("root"),
        "workspaceFolders": [{"uri": project.uri("root/folder"), "name": "folder"}]
    });
    let uri = project.uri("outside/query.sql");
    let at = clock();
    let assert_missing = |session: &mut Session, expected: &Path| {
        open_buffer(session, &uri, VALID, at(0));
        let updates = session.tick(at(150));
        assert_eq!(session.documents[&uri].schema_path.as_deref(), Some(expected));
        assert!(updates[0].diagnostics[0].message.contains(expected.to_str().unwrap()));
        assert!(session.documents[&uri].analysis.check_input.is_none());
    };
    let mut session = workspace(params.clone());
    let local = outside.join("schema.toml");
    assert_missing(&mut session, &local);
    project.write("outside/schema.toml", SCHEMA);
    assert!(session.tick(at(1000))[0].diagnostics.is_empty());
    params["initializationOptions"] = json!({"schemaPath": "configured.toml"});
    assert_missing(&mut workspace(params), &root.join("configured.toml"));
}

#[test]
fn save_resolves_transitive_schema_peers() {
    let project = Project::new("transitive");
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("")}));
    let uris = ["a.sql", "child/b.sql", "child/nested/c.sql"].map(|file| project.uri(file));
    let [a, b, c] = &uris;
    let at = clock();
    let parent = project.write("schema.toml", SCHEMA);
    open_all(&mut session, &[a, b], at(0));
    session.tick(at(150));
    let child = project.write("child/schema.toml", SCHEMA);
    open_buffer(&mut session, c, VALID, at(200));
    session.tick(at(350));
    let paths =
        |session: &Session| uris.each_ref().map(|uri| session.documents[uri].schema_path.clone());
    let revisions =
        |session: &Session| uris.each_ref().map(|uri| session.documents[uri].schema_revision);
    assert_eq!(paths(&session), [Some(parent.clone()), Some(parent.clone()), Some(child.clone())]);
    let before = revisions(&session);
    fs::write(&child, "tables = [").unwrap();
    let nested = project.write("child/nested/schema.toml", SCHEMA);
    save(&mut session, a, at(400));
    let updates = session.tick(at(400));
    assert_eq!(paths(&session), [Some(parent), Some(child), Some(nested)]);
    let after = revisions(&session);
    assert_eq!(after[0], before[0]);
    assert_ne!(after[1], before[1]);
    assert_ne!(after[2], before[2]);
    assert_eq!(updates.len(), 3);
    assert!(session.documents[b].analysis.diagnostics[0].message.contains("TOML"));
    assert!(session.documents[c].analysis.check_input.is_some());
    assert!(session.tick(at(1000)).is_empty());
    assert_eq!(revisions(&session), after);
}

fn checking_project(name: &str, text: &str) -> (Project, Session, Uri) {
    let project = Project::new(name);
    project.write("schema.toml", SCHEMA);
    project.write("query.sql", text);
    let uri = project.uri("query.sql");
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("")}));
    open_buffer(&mut session, &uri, text, Instant::now());
    (project, session, uri)
}

fn start_check(session: &mut Session, uri: &Uri) -> (CheckJob, Receiver<()>) {
    let now = Instant::now();
    save(session, uri, now);
    assert!(session.tick(now).iter().any(|p| p.uri == *uri && p.diagnostics.is_empty()));
    session.next_check(now).unwrap()
}

fn output(code: u8, report: &Value) -> Output {
    #[cfg(unix)]
    let status = ExitStatus::from_raw(i32::from(code) << 8);
    #[cfg(windows)]
    let status = ExitStatus::from_raw(u32::from(code));
    Output { status, stdout: serde_json::to_vec(report).unwrap(), stderr: Vec::new() }
}

fn proofs(job: &CheckJob) -> Value {
    let bound = job.input.bound;
    let outcome = json!({"Proven": {"bound": bound, "uses": []}});
    let result = |label| json!({"label": label, "outcome": outcome, "violation": null, "extra": 1});
    let results: Vec<_> = job.input.sites.iter().map(|site| result(&site.label)).collect();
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

const DIVISION_SQL: &str =
    "-- @law safe_division()\nSELECT 1 / NULLIF(order_id, 1) AS q FROM orders";

fn division_violation(job: &CheckJob) -> Value {
    let mut report = proofs(job);
    let result = &mut report["files"][0]["results"][0];
    let row = json!({"cells": [{"Int": 1}, {"Int": 0}, {"Int": 1}]});
    result["outcome"] = json!({"Violated": {
        "division": {
            "inputs": {"public.orders": {"columns": ["order_id"], "rows": [{"cells": [{"Int": 0}]}]}},
            "operands": {"columns": ["numerator", "denominator", "null_if"], "rows": [row]}
        },
        "witness": {"probe": 0, "row": row}
    }});
    result["violation"] = json!("division by zero in 1 / NULLIF(order_id, 1)");
    report
}

fn proven(job: &CheckJob) -> CheckResult {
    decode(&output(0, &proofs(job)), job)
}

fn replaced(report: &Value, pointer: &str, value: Value) -> Value {
    let mut changed = report.clone();
    *changed.pointer_mut(pointer).unwrap() = value;
    changed
}

#[test]
fn check_status_and_shape() {
    let sql = "-- @bound 4\n-- @law unique(order_id)\n-- @law unique(other)\n-- @law unique(other)\nSELECT order_id, order_id AS other FROM orders";
    let (_project, mut session, uri) = checking_project("report", sql);
    let (job, _cancel) = start_check(&mut session, &uri);
    let (good, bad) = (proofs(&job), violation(&job));
    assert_eq!(good["files"][0]["bound"], 4);
    let file = proven(&job).unwrap();
    assert_eq!(file.results.len(), 3);
    assert_eq!(file.results[1].label, file.results[2].label);
    let file = decode(&output(1, &bad), &job).unwrap();
    assert_eq!(file.results[0].violation.as_deref(), Some("order_id = 0: 2 rows"));
    assert!(matches!(decode(&output(2, &good), &job), Err(CheckError::Failed(_))));
    #[cfg(unix)]
    {
        let signal = Output { status: ExitStatus::from_raw(9), ..output(0, &good) };
        assert!(matches!(decode(&signal, &job), Err(CheckError::Failed(_))));
    }
    let malformed = Output { stdout: b"{".to_vec(), ..output(0, &good) };
    assert!(matches!(decode(&malformed, &job), Err(CheckError::Incompatible)));
    let mut missing = good.clone();
    missing["files"][0]["results"][0].as_object_mut().unwrap().remove("violation");
    let file_json = &good["files"][0];
    let (first, second, third) =
        (&file_json["results"][0], &file_json["results"][1], &file_json["results"][2]);
    for (code, report) in [
        (1, good.clone()),
        (0, bad.clone()),
        (0, replaced(&good, "/schema", json!("other.toml"))),
        (0, replaced(&good, "/files/0/query", json!("other.sql"))),
        (0, replaced(&good, "/files/0/bound", json!(3))),
        (0, replaced(&good, "/files/0/results/1/outcome/Proven/bound", json!(3))),
        (0, replaced(&good, "/files/0/results/1/outcome", json!({"Unknown": {}}))),
        (0, replaced(&good, "/files/0/results/1/label/part_of", json!("other"))),
        (0, replaced(&good, "/files/0/results/1/violation", json!("unexpected"))),
        (0, missing),
        (1, replaced(&bad, "/files/0/results/0/violation", Value::Null)),
        (1, replaced(&bad, "/files/0/results/0/violation", json!("   "))),
        (0, replaced(&good, "/files/0/results", json!([second, first, third]))),
        (0, replaced(&good, "/files/0/results", json!([first, second, third, first]))),
        (0, replaced(&good, "/files/0/results", json!([]))),
        (0, replaced(&good, "/files", json!([file_json, file_json]))),
        (0, replaced(&good, "/files", json!([]))),
    ] {
        assert!(matches!(decode(&output(code, &report), &job), Err(CheckError::Incompatible)));
    }
}

fn undecided(report: &Value, law: usize, reason: &str) -> Value {
    let outcome = json!({"Inconclusive": {"reason": reason}});
    replaced(report, &format!("/files/0/results/{law}/outcome"), outcome)
}

#[test]
fn a_report_with_an_inconclusive_law_needs_a_reason_and_the_matching_exit_code() {
    let sql = "-- @law unique(order_id)\n-- @law unique(other)\n\
               SELECT order_id, order_id AS other FROM orders";
    let (_project, mut session, uri) = checking_project("inconclusive report", sql);
    let (job, _cancel) = start_check(&mut session, &uri);
    let (good, bad) = (proofs(&job), violation(&job));
    let (tied, mixed) = (undecided(&good, 1, "a tie"), undecided(&bad, 1, "a tie"));
    for (code, report) in [(2, &tied), (1, &mixed), (2, &undecided(&tied, 0, "a tie"))] {
        assert_eq!(decode(&output(code, report), &job).unwrap().results.len(), 2);
    }
    let blank = undecided(&good, 1, " ");
    let explained = replaced(&tied, "/files/0/results/1/violation", json!("order_id = 0"));
    let other_query = replaced(&tied, "/files/0/query", json!("other.sql"));
    for report in [&mixed, &bad, &good, &blank, &explained, &other_query] {
        assert!(matches!(decode(&output(2, report), &job), Err(CheckError::Failed(_))));
    }
    let blank_beside_a_failure = undecided(&bad, 1, "");
    for (code, report) in [(0, &tied), (1, &tied), (0, &mixed), (1, &blank_beside_a_failure)] {
        assert!(matches!(decode(&output(code, report), &job), Err(CheckError::Incompatible)));
    }
}

#[test]
fn an_inconclusive_law_warns_with_its_reason_and_gives_no_proof() {
    let sql = "-- @law unique(order_id)\n-- @law unique(other)\n\
               SELECT order_id, order_id AS other FROM orders";
    for (code, severities) in [
        (1, vec![DiagnosticSeverity::ERROR, DiagnosticSeverity::WARNING]),
        (2, vec![DiagnosticSeverity::WARNING]),
    ] {
        let (_project, mut session, uri) = checking_project("inconclusive law", sql);
        let (job, _cancel) = start_check(&mut session, &uri);
        let first = if code == 1 { violation(&job) } else { proofs(&job) };
        let file = decode(&output(code, &undecided(&first, 1, "a tie\u{7}")), &job).unwrap();
        let update = session.finish(&job, Ok(file), Instant::now()).unwrap();
        let found: Vec<_> = update.diagnostics.iter().filter_map(|d| d.severity).collect();
        assert_eq!(found, severities);
        let warning = update.diagnostics.last().unwrap();
        assert_eq!(warning.message, "a tie\\u{7}");
        assert_eq!(warning.range.start, Position::new(1, 3));
        let doc = &session.documents[&uri];
        let verdict = |law: usize| crate::results::verdict(doc, job.input.sites[law].span.offset);
        assert_eq!(verdict(1).as_deref(), Some("Inconclusive\na tie\\u{7}"));
        let hints = crate::results::hints(doc, range_of((0, 0), (3, 0)));
        assert_eq!(hints.len(), usize::from(code == 2));
        assert!(hints.iter().all(|hint| hint.position.line == 0));
    }
}

#[test]
fn returns_shows_schema_evidence_and_static_proofs_for_a_count_over_a_cast() {
    let sql = "-- @law returns(n text)\n-- @law returns(n integer)\n\
               WITH c AS (SELECT player_id::text AS a FROM players) SELECT COUNT(*) AS n FROM c;";
    let schema = "[[tables]]\nname = 'players'\ncolumns = [{ name = 'player_id', type = 'int' }]";
    let project = Project::new("returns count");
    project.write("schema.toml", schema);
    project.write("query.sql", sql);
    let uri = project.uri("query.sql");
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("")}));
    open_buffer(&mut session, &uri, sql, Instant::now());
    let (job, _cancel) = start_check(&mut session, &uri);
    let prepared = prepare_query(sql, &parse_schema_toml(schema).unwrap(), None).unwrap();
    let reason = "column 1 (n) has type integer, expected text";
    let mut report = proofs(&job);
    let result = &mut report["files"][0]["results"][0];
    result["outcome"] = json!({"Violated": {"schema": prepared.output_schema}});
    result["violation"] = json!(reason);
    let changed = replaced(
        &report,
        "/files/0/results/0/outcome/Violated/schema/columns/0/name",
        json!("other"),
    );
    assert!(matches!(decode(&output(1, &changed), &job), Err(CheckError::Incompatible)));
    let file = decode(&output(1, &report), &job).unwrap();
    let update = session.finish(&job, Ok(file), Instant::now()).unwrap();
    assert_eq!(update.diagnostics.len(), 1);
    assert_eq!(update.diagnostics[0].message, reason);
    assert_eq!(update.diagnostics[0].range.start, Position::new(0, 3));
    let doc = &session.documents[&uri];
    let verdict = |index: usize| crate::results::verdict(doc, job.input.sites[index].span.offset);
    assert_eq!(verdict(0), Some(format!("Violated\n{reason}")));
    assert_eq!(verdict(1).as_deref(), Some("Proven from the output schema"));
    let hints = crate::results::hints(doc, range_of((0, 0), (3, 0)));
    assert_eq!(hints.len(), 1);
    assert_eq!(json!(hints[0].label), "Proven from the output schema");
}

#[test]
fn report_rejects_evidence_for_the_wrong_law_and_mixed_evidence() {
    let sql =
        "-- @law returns(order_id text)\n-- @law unique(order_id)\nSELECT order_id FROM orders";
    let (_project, mut session, uri) = checking_project("returns evidence", sql);
    let (job, _cancel) = start_check(&mut session, &uri);
    let prepared = prepare_query(sql, &parse_schema_toml(SCHEMA).unwrap(), None).unwrap();
    let rows = violation(&job);
    let mut mixed = rows.clone();
    mixed["files"][0]["results"][0]["outcome"]["Violated"]["schema"] =
        json!(prepared.output_schema);
    let mut wrong_law = proofs(&job);
    let unique = &mut wrong_law["files"][0]["results"][1];
    unique["outcome"] = json!({"Violated": {"schema": prepared.output_schema}});
    unique["violation"] = json!("duplicate order_id");
    for report in [rows, mixed, wrong_law] {
        assert!(matches!(decode(&output(1, &report), &job), Err(CheckError::Incompatible)));
    }
}

#[test]
fn safe_division_shows_the_offending_operands_and_input_in_the_editor() {
    let (_project, mut session, uri) = checking_project("division evidence", DIVISION_SQL);
    let (job, _cancel) = start_check(&mut session, &uri);
    let file = decode(&output(1, &division_violation(&job)), &job).unwrap();
    let update = session.finish(&job, Ok(file), Instant::now()).unwrap();
    let reason = "division by zero in 1 / NULLIF(order_id, 1)";
    assert_eq!(update.diagnostics.len(), 1);
    assert_eq!(update.diagnostics[0].message, reason);
    let doc = &session.documents[&uri];
    let verdict = crate::results::verdict(doc, job.input.sites[0].span.offset).unwrap();
    assert_eq!(
        verdict,
        format!(
            "Violated\n{reason}\n\npublic.orders\norder_id\n0\n\n\
                 Division operands\nnumerator\tdenominator\tnull_if\n1\t0\t1"
        )
    );
}

#[test]
fn safe_division_shows_constant_numeric_operands_with_an_empty_input() {
    let sql = "-- @law safe_division()\nSELECT 1.5 / 0 AS q FROM orders WHERE FALSE";
    let (_project, mut session, uri) = checking_project("division constant", sql);
    let (job, _cancel) = start_check(&mut session, &uri);
    let mut report = proofs(&job);
    let result = &mut report["files"][0]["results"][0];
    let row = json!({"cells": [{"Numeric": "1.5"}, {"Int": 0}]});
    result["outcome"] = json!({"Violated": {
        "division": {
            "inputs": {"public.orders": {"columns": ["order_id"], "rows": []}},
            "operands": {"columns": ["numerator", "denominator"], "rows": [row]}
        },
        "witness": {"probe": 0, "row": row}
    }});
    result["violation"] = json!("division by zero in 1.5 / 0");
    let file = decode(&output(1, &report), &job).unwrap();
    session.finish(&job, Ok(file), Instant::now()).unwrap();
    let doc = &session.documents[&uri];
    let verdict = crate::results::verdict(doc, job.input.sites[0].span.offset).unwrap();
    assert!(verdict.contains("public.orders\norder_id\n(empty)"));
    assert!(verdict.ends_with("Division operands\nnumerator\tdenominator\n1.5\t0"));
    assert!(!verdict.contains("Query output"));
}

#[test]
fn division_evidence_requires_the_right_law_and_one_matching_witness_row() {
    let (_project, mut session, uri) = checking_project("division shape", DIVISION_SQL);
    let (job, _cancel) = start_check(&mut session, &uri);
    let report = division_violation(&job);
    let path = "/files/0/results/0/outcome/Violated";
    let evidence = report.pointer(path).unwrap();
    let row = &evidence["witness"]["row"];
    let rows = violation(&job);
    let mut mixed = report.clone();
    mixed.pointer_mut(path).unwrap()["counterexample"] =
        rows.pointer(path).unwrap()["counterexample"].clone();
    let mut missing = report.clone();
    missing.pointer_mut(path).unwrap().as_object_mut().unwrap().remove("witness");
    let mut extra = report.clone();
    extra.pointer_mut(path).unwrap()["division"]["output"] = json!({"columns": [], "rows": []});
    let mut wrong_key = report.clone();
    let fields = wrong_key.pointer_mut(path).unwrap().as_object_mut().unwrap();
    let operands = fields.remove("division").unwrap();
    fields.insert("other".to_owned(), operands);
    for invalid in [rows, mixed, missing, extra, wrong_key] {
        assert!(matches!(decode(&output(1, &invalid), &job), Err(CheckError::Incompatible)));
    }
    for (slot, value) in [
        (0, json!({"Text": "one"})),
        (0, json!({"Numeric": "NaN"})),
        (0, json!("Null")),
        (1, json!("Null")),
        (1, json!({"Int": 5})),
        (2, json!({"Int": 0})),
    ] {
        let mut invalid = report.clone();
        let fields = invalid.pointer_mut(path).unwrap();
        fields["division"]["operands"]["rows"][0]["cells"][slot] = value.clone();
        fields["witness"]["row"]["cells"][slot] = value;
        assert!(matches!(decode(&output(1, &invalid), &job), Err(CheckError::Incompatible)));
    }
    for (field, value) in [
        ("division", Value::Null),
        ("witness/probe", json!(1)),
        ("witness/row/cells/0", json!({"Int": 2})),
        ("division/inputs/public.orders/rows/0/cells", json!([])),
        ("division/operands/columns", json!(["numerator", "denominator"])),
        ("division/operands/columns/0", json!("quotient")),
        ("division/operands/rows", json!([])),
        ("division/operands/rows", json!([row, row])),
    ] {
        let invalid = replaced(&report, &format!("{path}/{field}"), value);
        assert!(matches!(decode(&output(1, &invalid), &job), Err(CheckError::Incompatible)));
    }
    let (_other, mut session, uri) = checking_project("division wrong law", VALID);
    let (other, _cancel) = start_check(&mut session, &uri);
    assert!(matches!(
        decode(&output(1, &division_violation(&other)), &other),
        Err(CheckError::Incompatible)
    ));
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
            let malformed = replaced(&report, &format!("{example}/{table}/rows/0/cells"), cells);
            assert!(matches!(decode(&output(1, &malformed), &job), Err(CheckError::Incompatible)));
        }
    }
}

#[test]
fn checker_resolution() {
    let (project, _, uri) = checking_project("resolution", VALID);
    let executable = |name: &str| project.0.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let (default, explicit) = (executable("sqlws"), executable("custom checker"));
    for file in [&default, &explicit] {
        fs::write(file, "").unwrap();
        #[cfg(unix)]
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let resolve_command = |options: Value| {
        let mut session = workspace(json!({"capabilities": {}, "initializationOptions": options}));
        open_buffer(&mut session, &uri, VALID, Instant::now());
        let (job, _cancel) = start_check(&mut session, &uri);
        worker::command(&job, Some(project.0.as_os_str()))
    };
    let command = resolve_command(json!({"sqlwsPath": explicit})).unwrap();
    assert_eq!(command.get_program(), explicit);
    let path = |file: &str| project.0.join(file).to_str().unwrap().to_owned();
    let (schema, query) = (path("schema.toml"), path("query.sql"));
    let args = command.get_args().map(|arg| arg.to_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(args, ["check", "--schema", &schema, "--format", "json", &query]);
    assert_eq!(resolve_command(json!({})).unwrap().get_program(), default);
    for invalid in [executable("absent"), PathBuf::from("sqlws")] {
        assert!(matches!(resolve_command(json!({"sqlwsPath": invalid})), Err(CheckError::Launch)));
    }
}

fn verify_replacement(session: &mut Session, a: &CheckJob, now: Instant) {
    assert!(session.next_check(now).is_none());
    assert!(session.finish(a, Err(CheckError::Cancelled), now).is_none());
    let (b, _cancel) = session.next_check(now).unwrap();
    assert_ne!(a.id, b.id);
    assert!(session.finish(a, Err(CheckError::Launch), now).is_none());
    assert!(session.finish(&b, proven(&b), now).unwrap().diagnostics.is_empty());
    assert!(session.finish(a, decode(&output(1, &violation(a)), a), now).is_none());
    let doc = &session.documents[&a.uri];
    assert!(doc.report.as_ref().unwrap().results[0].violation.is_none());
    assert!(doc.analysis.diagnostics.is_empty());
}

#[test]
fn discard_stale_checks() {
    let (project, mut session, uri) = checking_project("stale", VALID);
    for event in ["reopen", "edit", "schema", "save"] {
        let (a, cancel) = start_check(&mut session, &uri);
        let now = Instant::now();
        match event {
            "reopen" => {
                let closed = session.close(&uri).unwrap();
                open_buffer(&mut session, &uri, VALID, now);
                assert_eq!(session.documents[&uri].version, closed.version);
                assert_ne!(session.documents[&uri].revision, closed.revision);
            }
            "edit" => {
                edit(&mut session, &uri, 2, &format!("{VALID}\n"), now);
                project.write("query.sql", &format!("{VALID}\n"));
            }
            "schema" => {
                project.write("schema.toml", &format!("{SCHEMA}\n"));
                session.tick(now + Duration::from_secs(2));
            }
            _ => {}
        }
        assert_eq!(cancel.is_full(), event != "save");
        save(&mut session, &uri, now);
        session.tick(now);
        cancel.try_recv().unwrap();
        verify_replacement(&mut session, &a, now);
    }
    let (job, cancel) = start_check(&mut session, &uri);
    assert!(session.documents[&uri].report.is_none());
    session.shutdown();
    cancel.try_recv().unwrap();
    assert!(session.finish(&job, proven(&job), Instant::now()).is_none());
    assert!(session.next_check(Instant::now()).is_none());
}

#[test]
fn blocked_check_keeps_serving_and_shutdown_cancels() {
    let (_project, _, uri) = checking_project("blocked", VALID);
    let (started, ready) = bounded(1);
    let (fail, failure) = bounded(1);
    let (client, handle) = connect(json!({"capabilities": {}}), move |server| {
        serve_with_worker(server, Instant::now, |_, cancel| {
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
    editor_open(&client, &uri, VALID);
    let check = || {
        notify(&client, "textDocument/didSave", document(&uri));
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(published(&client, &uri, 1).is_empty());
    };
    check();
    assert_eq!(error_code(&client, 3, "unknown", Value::Null), -32601);
    check();
    fail.send(()).unwrap();
    assert_unavailable(&published(&client, &uri, 1), "versions");
    check();
    shutdown(&client, handle);
    assert!(client.receiver.is_empty());
}

#[test]
fn recheck_disk_and_selected_schema_before_success_or_error() {
    let (project, mut session, _) = checking_project("delivery", VALID);
    let uri = project.uri("child/query.sql");
    let (query, schema) = (project.0.join("child/query.sql"), project.0.join("child/schema.toml"));
    let now = Instant::now();
    open_buffer(&mut session, &uri, VALID, now);
    for failed in [false, true] {
        for change in ["selection", "query", "schema"] {
            project.write("child/query.sql", &VALID.replace('\n', "\r\n"));
            project.write("schema.toml", SCHEMA);
            let (job, _cancel) = start_check(&mut session, &uri);
            match change {
                "selection" => fs::write(&schema, SCHEMA).unwrap(),
                "query" => fs::write(&query, VALID).unwrap(),
                _ => fs::write(project.0.join("schema.toml"), format!("{SCHEMA}\n")).unwrap(),
            }
            let result = if failed { Err(CheckError::Launch) } else { proven(&job) };
            assert!(session.finish(&job, result, now).is_none());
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
    open_buffer(&mut session, &b, VALID, now);
    let (first, _cancel) = start_check(&mut session, &a);
    for (version, trailing) in [(2, ""), (3, " "), (4, "\n")] {
        let text = format!("{VALID}{trailing}");
        project.write("b.sql", &text);
        edit(&mut session, &b, version, &text, now);
        save(&mut session, &b, now);
        session.tick(now);
        assert!(session.next_check(now).is_none());
    }
    session.finish(&first, proven(&first), now);
    let (last, _cancel) = session.next_check(now).unwrap();
    assert_eq!((&last.uri, last.revision), (&b, session.documents[&b].revision));
    session.finish(&last, proven(&last), now);
    assert!(session.next_check(now).is_none());
    edit(&mut session, &b, 5, VALID, now);
    assert!(session.documents[&b].report.is_none());
    session.request_check(&b, Trigger::Command(1.into()), now).unwrap();
    session.tick(now);
    let error = session.responses.pop().unwrap().error.unwrap();
    assert_eq!(error.message, "Save the query before checking");
    assert!(session.next_check(now).is_none());
    save(&mut session, &b, now);
    session.tick(now);
    assert!(session.next_check(now).is_none());
    project.write("b.sql", VALID);
    session.request_check(&b, Trigger::Command(2.into()), now).unwrap();
    session.tick(now);
    assert!(session.responses.pop().unwrap().error.is_none());
    assert!(session.next_check(now).is_some());
}

#[test]
fn skipped_saves_warn_once_clear_proofs_and_recover() {
    let (project, _, uri) = checking_project("skipped", VALID);
    let query = project.0.join("query.sql");
    let (client, handle) = editor_client(&json!({}), proven);
    editor_open(&client, &uri, VALID);
    let recheck = || {
        notify(&client, "textDocument/didSave", document(&uri));
        assert!(published(&client, &uri, 1).is_empty());
        assert!(published(&client, &uri, 1).is_empty());
        assert!(law_hover(&client, &uri, 0).contains("Proven"));
    };
    for failure in ["differs", "Cannot read", "notification"] {
        fs::write(&query, VALID).unwrap();
        recheck();
        let mut params = document(&uri);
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
    recheck();
    shutdown(&client, handle);
}

#[test]
fn unavailable_checker_warns_once_and_retries() {
    let (project, _, uri) = checking_project("retry", VALID);
    let missing = project.0.join("missing checker's binary");
    let options = json!({"sqlwsPath": missing});
    let mut session = workspace(json!({"capabilities": {}, "initializationOptions": options}));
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
        assert_unavailable(&session.finish(&job, result, now).unwrap().diagnostics, expected);
        assert!(session.documents[&uri].report.is_none());
    }
    let (job, _cancel) = start_check(&mut session, &uri);
    assert!(session.finish(&job, proven(&job), now).unwrap().diagnostics.is_empty());
    assert!(session.documents[&uri].report.is_some());
}

#[cfg(unix)]
#[test]
fn fifo_inputs_do_not_block_diagnostics_or_requests() {
    let project = Project::new("fifo");
    let fifo = project.0.join("pipe");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    let schema = project.0.join("schema.toml");
    symlink(&fifo, &schema).unwrap();
    let uri = project.uri("query.sql");
    let (client, handle) = connect(json!({"capabilities": {}}), |server| serve(server).unwrap());
    editor_open(&client, &uri, VALID);
    let marker = range_of((0, 3), (0, 24));
    assert_errors(&published(&client, &uri, 1), &[(marker, "Cannot read schema")]);
    assert!(law_hover(&client, &uri, 0).contains("unique"));
    fs::remove_file(&schema).unwrap();
    fs::write(&schema, SCHEMA).unwrap();
    fs::rename(fifo, project.0.join("query.sql")).unwrap();
    notify(&client, "textDocument/didSave", document(&uri));
    assert_unavailable(&published(&client, &uri, 1), "Cannot read");
    assert!(law_hover(&client, &uri, 0).contains("unique"));
    shutdown(&client, handle);
}

#[cfg(unix)]
fn stub_checker(project: &Project, script: &str) -> PathBuf {
    let stub = project.write("test checker", script);
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
    stub
}

#[cfg(unix)]
#[test]
fn oversized_checker_output_stops_the_child() {
    let (project, mut session, uri) = checking_project("oversize", VALID);
    let script = "#!/bin/sh\nhead -c 67108865 /dev/zero\nexec /bin/sleep 5\n";
    let (mut job, cancel) = start_check(&mut session, &uri);
    job.sqlws_path = Some(stub_checker(&project, script));
    let (sent, received) = bounded(1);
    let handle = thread::spawn(move || sent.send(worker::run(&job, &cancel)));
    let result = received.recv_timeout(Duration::from_secs(3));
    session.shutdown();
    handle.join().unwrap().unwrap();
    assert!(result.unwrap().unwrap_err().to_string().contains("64 MiB"));
}

#[cfg(unix)]
#[test]
fn checker_drains_both_pipes_and_reaps_on_cancellation() {
    let (project, mut session, uri) = checking_project("subprocess", VALID);
    let script = r#"#!/bin/sh
if [ -f "$6.json" ]; then
    /bin/cat "$6.json" >&2
    /bin/cat "$6.json"
    exit 1
fi
echo "$$" > "$6.pid"
exec /bin/sleep 5
"#;
    let (mut job, cancel) = start_check(&mut session, &uri);
    job.sqlws_path = Some(stub_checker(&project, script));
    let mut data = violation(&job);
    data["extra"] = json!("x".repeat(512 * 1024));
    let path = project.write("query.sql.json", &serde_json::to_string(&data).unwrap());
    assert!(worker::run(&job, &cancel).unwrap().results[0].violation.is_some());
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
    session.request_check(&uri, Trigger::Command(7.into()), now).unwrap();
    let obsolete = session.plan(now, None).read();
    project.write("query.sql", &format!("{VALID}\n"));
    save(&mut session, &uri, now);
    let cancelled = session.responses.pop().unwrap();
    assert_eq!(cancelled.id, 7.into());
    assert!(cancelled.error.is_some());
    assert!(session.apply_tick(obsolete).unwrap().is_empty());
    assert!(session.next_check(now).is_none());
    assert_unavailable(&session.tick(now)[0].diagnostics, "differs");
    save(&mut session, &uri, now);
    let obsolete = session.plan(now, None).read();
    session.close(&uri);
    project.write("query.sql", VALID);
    open_buffer(&mut session, &uri, VALID, now);
    save(&mut session, &uri, now);
    assert!(session.apply_tick(obsolete).unwrap().is_empty());
    assert!(session.tick(now)[0].diagnostics.is_empty());
    assert!(session.next_check(now).is_some());
}

#[test]
fn ready_reply_makes_progress_under_continuous_client_traffic() {
    let (_project, mut session, uri) = checking_project("fairness", VALID);
    let (server, client) = Connection::memory();
    let (jobs, _pending) = bounded(1);
    let (completed, replies) = bounded(1);
    let mut worker = Worker::new(jobs, replies).unwrap();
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
        let mut worker = Worker::new(jobs, replies).unwrap();
        let (job, cancel) = start_check(&mut session, &uri);
        let result = if success { proven(&job) } else { Err(CheckError::Launch) };
        completed.send((job, result)).unwrap();
        notify(&client, "textDocument/didSave", document(&uri));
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
        assert!(session.finish(&job, result, now).is_none());
        assert!(session.documents[&uri].analysis.diagnostics.is_empty());
    }
}

#[test]
fn queued_checks_revalidate_inputs_before_dispatch() {
    let project = Project::new("dispatch");
    let files = ["a.sql", "b.sql", "c/query.sql", "d/sub/query.sql", "last.sql"];
    for path in ["schema.toml", "c/schema.toml", "d/schema.toml"] {
        project.write(path, SCHEMA);
    }
    for file in files {
        project.write(file, VALID);
    }
    let (started, ready) = crossbeam_channel::unbounded();
    let (release, blocked) = bounded(1);
    let first = project.uri("a.sql");
    let now = Instant::now();
    let timeout = Duration::from_secs(3);
    let init = json!({"capabilities": {}, "rootUri": project.uri("")});
    let run = move |job: &CheckJob, _: &Receiver<()>| -> CheckResult {
        started.send(job.uri.clone()).unwrap();
        if job.uri == first {
            blocked.recv_timeout(timeout).unwrap();
        }
        Err(CheckError::Cancelled)
    };
    let (client, handle) =
        connect(init, move |server| serve_with_worker(server, || now, run).unwrap());
    for uri in files.map(|file| project.uri(file)) {
        editor_open(&client, &uri, VALID);
        notify(&client, "textDocument/didSave", document(&uri));
        assert!(published(&client, &uri, 1).is_empty());
    }
    assert_eq!(ready.recv_timeout(timeout).unwrap(), project.uri("a.sql"));
    assert!(ready.is_empty());
    project.write("b.sql", &format!("{VALID} WHERE order_id = 1"));
    project.write("c/schema.toml", &format!("{SCHEMA}\n"));
    project.write("d/sub/schema.toml", SCHEMA);
    release.send(()).unwrap();
    let next = ready.recv_timeout(timeout).unwrap();
    send_request(&client, 2, "shutdown", Value::Null);
    notify(&client, "exit", Value::Null);
    handle.join().unwrap();
    assert_eq!(next, project.uri("last.sql"));
    assert!(ready.is_empty());
}

fn tokens(client: &Connection, uri: &Uri) -> String {
    let result = editor_result(client, "textDocument/semanticTokens/full", document(uri));
    let data: Vec<u32> = serde_json::from_value(result["data"].clone()).unwrap();
    data.chunks(5).map(|token| format!("{token:?}")).collect::<Vec<_>>().join(" ")
}

fn assert_plain_completions(items: &Value) {
    let items = items.as_array().unwrap();
    let mut names = items.iter().map(|item| item["label"].as_str().unwrap()).collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(names, ["preserves_count", "preserves_sum"]);
    for item in items {
        assert_eq!(item["textEdit"]["range"], json!(range_of((0, 8), (0, 11))));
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
    assert!(tokens(&client, &uri).starts_with("[0, 3, 4, 0, 0] [0, 5, 6, 1, 0] "));
    let edit = |version, text| {
        notify(&client, "textDocument/didChange", change_params(&uri, version, text));
    };
    let complete = |column| at(&client, &uri, "textDocument/completion", 0, column);
    edit(2, "SELECT '-- @law unique(id)'\n-- @law unique(id)");
    assert!(tokens(&client, &uri).is_empty());
    assert_eq!(complete(15), json!([]));
    assert_eq!(at(&client, &uri, "textDocument/hover", 1, 9), Value::Null);
    edit(3, "-- @");
    assert_eq!(actions(&client, &uri), json!([]));
    let heads = complete(4);
    assert_eq!([&heads[0]["label"], &heads[1]["label"]], ["@law", "@bound"]);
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
    let snippet = "preserves_sum(${1:orders}.${2:amount} -> ${3:total_amount})";
    assert_eq!(sum["textEdit"]["newText"], snippet);
    assert_eq!(sum["textEdit"]["range"], json!(range_of((1, 8), (1, 12))));
    let expected = "[1, 3, 4, 0, 0] [0, 5, 4, 1, 0] [1, 3, 4, 0, 0] [0, 5, 6, 1, 0] [0, 7, 4, 2, 0] \
        [0, 6, 14, 3, 0] [0, 15, 1, 4, 0] [0, 2, 4, 0, 0] [1, 3, 6, 0, 0] [0, 7, 2, 5, 0]";
    assert_eq!(tokens(&client, &uri), expected);
    notify(&client, "textDocument/didChange", change_params(&uri, 2, "-- @law pre (orders)"));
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

fn worked_report(job: &CheckJob) -> CheckResult {
    let mut report = violation(job);
    let results = &mut report["files"][0]["results"];
    results[0]["outcome"]["Violated"]["counterexample"]["inputs"]["public.orders"] = json!({
        "columns": ["order_id", "amount"], "rows": [{"cells": [{"Int": 0}, {"Int": 1}]}]
    });
    results[2]["outcome"] = results[0]["outcome"].clone();
    results[2]["violation"] = json!("SUM(total_amount) = -3, SUM(public.orders.amount) = -2");
    decode(&output(1, &report), job)
}

fn assert_worked_results(client: &Connection, uri: &Uri) -> Value {
    let errors = published(client, uri, 1);
    assert_eq!(errors.iter().map(|d| d.range.start.line).collect::<Vec<_>>(), [0, 2]);
    assert_eq!(errors[0].message, "order_id = 0: 2 rows");
    assert_eq!(errors[1].message, "SUM(total_amount) = -3, SUM(public.orders.amount) = -2");
    assert!(errors.iter().all(|d| d.severity == Some(DiagnosticSeverity::ERROR)));
    refresh(client);
    let proof = hints(client, uri, Position::new(5, 0));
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
    project.write("schema.toml", WORKED_SCHEMA);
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
    let title = "SQLWS — Check saved query";
    let action = json!([{"title": title, "command": "sqlws.check", "arguments": [uri]}]);
    assert_eq!(actions(&client, &uri), action);
    let execute = json!({"command": "sqlws.check", "arguments": [uri]});
    assert_eq!(editor_result(&client, "workspace/executeCommand", execute), Value::Null);
    assert!(published(&client, &uri, 1).is_empty());
    let pending = law_hover(&client, &uri, 0);
    assert!(pending.contains("nulls_distinct"));
    assert!(!pending.contains("Query output"));
    let end = Position::new(5, 0);
    assert_eq!(hints(&client, &uri, end), json!([]));
    release.send(()).unwrap();
    let proof = assert_worked_results(&client, &uri);
    notify(&client, "textDocument/didChange", change_params(&uri, 1, VALID));
    assert_eq!(hints(&client, &uri, end), proof);
    notify(&client, "textDocument/didChange", change_params(&uri, 2, VALID));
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
    notify(&client, "textDocument/didSave", document(&uri));
    assert!(published(&client, &uri, 1).is_empty());
    let errors = published(&client, &uri, 1);
    assert_eq!(errors.iter().map(|d| d.range.start).collect::<Vec<_>>(), [Position::new(1, 3)]);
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
    editor_open(&client, &uri, VALID);
    for retry in [false, true] {
        notify(&client, "textDocument/didSave", document(&uri));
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
    notify(&client, "textDocument/didClose", document(&uri));
    assert!(published(&client, &uri, 1).is_empty());
    refresh(&client);
    editor_open(&client, &uri, VALID);
    assert_eq!(hints(&client, &uri, Position::new(1, 0)), json!([]));
    shutdown(&client, handle);
}

#[test]
fn check_command_requires_one_open_saved_file_query() {
    let (client, handle) = editor_client(&json!({}), |_| panic!("invalid check ran"));
    let untitled = "untitled:///query.sql".parse().unwrap();
    editor_open(&client, &untitled, VALID);
    notify(&client, "textDocument/didSave", document(&untitled));
    assert_eq!(actions(&client, &untitled), json!([]));
    assert!(law_hover(&client, &untitled, 0).contains("unique"));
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
