use std::fs;
use std::time::Instant;

use serde_json::json;

use super::support::{Project, SCHEMA, document, editor_open, notify, published};
use super::{
    Trigger, checking_project, clock, edit, editor_client, law_hover, open_buffer, proven, save,
    shutdown, single, start_check, workspace,
};

const QUERY: &str = "-- @law same_as(\"saved/prior.sql\")\nSELECT order_id FROM orders";
const PRIOR: &str = "SELECT order_id FROM orders";
const CHANGED: &str = "SELECT DISTINCT order_id FROM orders";

#[cfg(unix)]
#[test]
fn checker_confirms_the_saved_sources_and_cancels_a_blocked_input_pipe() {
    let (project, mut session, uri) = checking_project("reference-pipe", QUERY);
    let prior = format!("{PRIOR}{}", " ".repeat(512 * 1024));
    let path = project.write("saved/prior.sql", &prior);
    let (mut job, cancel) = start_check(&mut session, &uri);
    let script = r#"#!/bin/sh
test "$7" = "--confirm-editor-inputs" || exit 2
/bin/cat > "$6.inputs"
/bin/cat "$6.report"
"#;
    job.sqlws_path = Some(super::stub_checker(&project, script));
    project.write("query.sql.report", &serde_json::to_string(&super::proofs(&job)).unwrap());
    fs::write(&path, CHANGED).unwrap();
    super::worker::run(&job, &cancel).unwrap();
    fs::write(path, &prior).unwrap();
    let sent: serde_json::Value =
        serde_json::from_slice(&fs::read(project.0.join("query.sql.inputs")).unwrap()).unwrap();
    assert_eq!(sent["schema"], SCHEMA);
    assert_eq!(sent["query"], QUERY);
    assert_eq!(sent["references"]["saved/prior.sql"].as_str().map(str::len), Some(prior.len()));
    assert!(sent["references"]["saved/prior.sql"] == prior);

    let no_input = "#!/bin/sh\nexec 0<&-\n/bin/cat \"$6.report\"\n";
    job.sqlws_path = Some(super::stub_checker(&project, no_input));
    assert!(super::worker::run(&job, &cancel).is_err());

    let blocked = "#!/bin/sh\necho started > \"$6.wait\"\nexec /bin/sleep 5\n";
    job.sqlws_path = Some(super::stub_checker(&project, blocked));
    let handle = std::thread::spawn(move || super::worker::run(&job, &cancel));
    let until = Instant::now() + std::time::Duration::from_secs(3);
    while !project.0.join("query.sql.wait").is_file() {
        assert!(Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    session.close(&uri);
    assert!(matches!(handle.join().unwrap(), Err(super::CheckError::Cancelled)));
    assert!(Instant::now() < until);
}

#[test]
fn editor_checks_a_reference_without_a_temporary_error() {
    let (project, _, uri) = checking_project("reference-editor", QUERY);
    project.write("saved/prior.sql", PRIOR);
    let (client, handle) = editor_client(&json!({}), proven);
    editor_open(&client, &uri, QUERY);
    notify(&client, "textDocument/didSave", document(&uri));
    assert!(published(&client, &uri, 1).is_empty());
    assert!(published(&client, &uri, 1).is_empty());
    assert!(law_hover(&client, &uri, 0).contains("Proven"));
    shutdown(&client, handle);
}

#[test]
fn editing_the_query_discards_the_previous_reference_read() {
    let (project, mut session, uri) = checking_project("reference-edit", QUERY);
    let prior = project.write("saved/prior.sql", PRIOR);
    let now = Instant::now();
    save(&mut session, &uri, now);
    assert!(session.apply_tick(session.plan(now, None).read()).unwrap().is_empty());
    let obsolete = session.plan(now, None).read();
    let query = QUERY.replace("saved/prior.sql", "other.sql");
    edit(&mut session, &uri, 2, &query, now);
    project.write("query.sql", &query);
    save(&mut session, &uri, now);
    assert!(session.apply_tick(obsolete).unwrap().is_empty());
    let current = single(session.tick(now), &uri);
    assert!(current.diagnostics[0].message.contains("other.sql"));
    assert!(!session.documents[&uri].analysis.references.contains(&project.0, &prior));
    assert!(session.checks.next().is_none());
}

#[test]
fn shared_schema_changes_use_the_current_reference_for_each_query() {
    let (project, mut session, uri) = checking_project("reference-schema", QUERY);
    let other = project.uri("other.sql");
    project.write("other.sql", super::VALID);
    project.write("saved/prior.sql", PRIOR);
    let now = Instant::now();
    open_buffer(&mut session, &other, super::VALID, now);
    save(&mut session, &other, now);
    save(&mut session, &uri, now);
    let updates = session.tick(now);
    assert_eq!(updates.len(), 2);
    assert!(updates.iter().all(|update| update.diagnostics.is_empty()));
    project.write("schema.toml", &format!("{SCHEMA}\n"));
    project.write("saved/prior.sql", "SELECT missing FROM orders");
    save(&mut session, &other, now);
    let updates = session.tick(now);
    let peer = updates.iter().find(|update| update.uri == uri).unwrap();
    assert!(peer.diagnostics[0].message.contains("missing"));
}

#[test]
fn reference_io_uses_the_worker_snapshot_and_preserves_the_command() {
    let (project, mut session, uri) = checking_project("reference-worker", QUERY);
    let prior = project.write("saved/prior.sql", PRIOR);
    let now = Instant::now();
    session.request_check(&uri, Trigger::Command(7.into()), now).unwrap();
    let initial = session.plan(now, None).read();
    assert!(session.apply_tick(initial).unwrap().is_empty());
    assert_eq!(session.deadline(), Some(now));
    assert!(session.responses.is_empty());
    assert!(session.checks.next().is_none());

    let inputs = session.plan(now, None).read();
    fs::remove_file(prior).unwrap();
    let update = single(session.apply_tick(inputs).unwrap(), &uri);
    assert!(update.diagnostics.is_empty());
    assert_eq!(session.responses.len(), 1);
    assert_eq!(session.responses[0].id, 7.into());
    assert!(session.responses[0].error.is_none());
    let (job, _cancel) = session.checks.next().unwrap();
    let stale = session.plan(now, Some(&uri)).read();
    assert!(!session.dispatch(&job, stale).unwrap());
    let next = single(session.tick(now), &uri);
    assert!(next.diagnostics[0].message.contains("saved/prior.sql"));
}

#[test]
fn a_reference_save_invalidates_a_validation_in_flight_at_the_same_time() {
    let (project, mut session, uri) = checking_project("reference-save-race", QUERY);
    let path = project.write("saved/prior.sql", PRIOR);
    let now = Instant::now();
    save(&mut session, &uri, now);
    assert!(single(session.tick(now), &uri).diagnostics.is_empty());
    save(&mut session, &uri, now);
    let inputs = session.plan(now, None).read();
    let reference = project.uri("saved/prior.sql");
    let broken = "SELECT missing FROM orders";
    fs::write(path, broken).unwrap();
    open_buffer(&mut session, &reference, broken, now);
    save(&mut session, &reference, now);
    assert!(session.apply_tick(inputs).unwrap().is_empty());
    let next = single(session.tick(now), &uri);
    assert!(next.diagnostics[0].message.contains("missing"));
    assert!(session.checks.next().is_none());
}

#[test]
fn invalid_queries_skip_reference_io_and_recovery_retains_detailed_file_errors() {
    let (project, mut session, uri) = checking_project("reference-invalid", QUERY);
    fs::create_dir_all(project.0.join("saved/prior.sql")).unwrap();
    let now = Instant::now();
    for (version, sql) in [
        (2, QUERY.replace("same_as", "unknown")),
        (3, QUERY.replace("SELECT order_id", "SELECT )")),
        (4, QUERY.replace("order_id", "missing")),
    ] {
        edit(&mut session, &uri, version, &sql, now);
        session.request_check(&uri, Trigger::Save, now).unwrap();
        let update = single(session.apply_tick(session.plan(now, None).read()).unwrap(), &uri);
        assert_eq!(update.diagnostics.len(), 1);
        assert!(session.documents[&uri].analysis.references.is_empty());
    }
    edit(&mut session, &uri, 5, QUERY, now);
    project.write("schema.toml", "[invalid");
    save(&mut session, &uri, now);
    let invalid = single(session.tick(now), &uri);
    assert!(invalid.diagnostics[0].message.contains("Invalid schema"));
    assert!(session.documents[&uri].analysis.references.is_empty());
    project.write("schema.toml", SCHEMA);
    save(&mut session, &uri, now);
    let recovered = single(session.tick(now), &uri);
    assert!(recovered.diagnostics[0].message.contains("expected a regular SQL file"));
}

#[test]
fn references_are_requested_in_order_and_only_once_per_name() {
    let query = format!("-- @law same_as(\"a.sql\")\n-- @law same_as(\"a.sql\")\n{QUERY}");
    let (project, mut session, uri) = checking_project("reference-repeat", &query);
    let now = Instant::now();
    project.write("a.sql", "SELECT missing FROM orders");
    save(&mut session, &uri, now);
    let update = single(session.tick(now), &uri);
    assert!(update.diagnostics[0].message.contains("missing"));
    let path = project.write("saved/prior.sql", PRIOR);
    assert!(!session.documents[&uri].analysis.references.contains(&project.0, &path));
    project.write("a.sql", PRIOR);
    save(&mut session, &uri, now);
    assert!(single(session.tick(now), &uri).diagnostics.is_empty());
    let input = session.documents[&uri].analysis.check_input.as_ref().unwrap();
    assert_eq!(input.sites.len(), 3);
    assert!(session.documents[&uri].analysis.references.contains(&project.0, &path));
}

#[test]
fn missing_reference_recovers_relative_to_the_query_and_invalidates_proofs() {
    let project = Project::new("reference-poll");
    project.write("schema.toml", SCHEMA);
    project.write("saved/prior.sql", PRIOR);
    project.write("child/query.sql", QUERY);
    let uri = project.uri("child/query.sql");
    let mut session = workspace(json!({"capabilities": {}, "rootUri": project.uri("")}));
    let at = clock();
    open_buffer(&mut session, &uri, QUERY, at(0));
    let missing = single(session.tick(at(150)), &uri);
    assert_eq!(missing.diagnostics.len(), 1);
    assert!(missing.diagnostics[0].message.contains("saved/prior.sql"));
    assert_eq!(missing.diagnostics[0].range.start.line, 0);
    assert!(session.documents[&uri].analysis.check_input.is_none());
    let path = project.write("child/saved/prior.sql", PRIOR);
    assert!(single(session.tick(at(1000)), &uri).diagnostics.is_empty());
    save(&mut session, &uri, at(1100));
    session.tick(at(1100));
    let (job, _cancel) = session.next_check(at(1100)).unwrap();
    session.finish(&job, proven(&job), at(1200)).unwrap();
    assert!(session.documents[&uri].report.is_some());
    assert!(session.tick(at(2000)).is_empty());
    fs::write(&path, CHANGED).unwrap();
    assert!(single(session.tick(at(3000)), &uri).diagnostics.is_empty());
    assert!(session.documents[&uri].report.is_none());
    fs::remove_file(path).unwrap();
    let deleted = single(session.tick(at(4000)), &uri);
    assert!(deleted.diagnostics[0].message.contains("saved/prior.sql"));
}

#[test]
fn changed_reference_rejects_queued_and_in_flight_results() {
    let (project, mut session, uri) = checking_project("reference-check", QUERY);
    let path = project.write("saved/prior.sql", PRIOR);
    let now = Instant::now();
    save(&mut session, &uri, now);
    session.tick(now);
    fs::write(&path, CHANGED).unwrap();
    assert!(session.next_check(now).is_none());
    let (job, _cancel) = start_check(&mut session, &uri);
    fs::write(&path, PRIOR).unwrap();
    assert!(session.finish(&job, proven(&job), Instant::now()).is_none());
    assert!(session.documents[&uri].report.is_none());
}

#[test]
fn saving_an_open_reference_clears_the_dependent_result_before_the_next_poll() {
    let (project, mut session, uri) = checking_project("reference-save", QUERY);
    let path = project.write("saved/prior.sql", PRIOR);
    let (job, _cancel) = start_check(&mut session, &uri);
    let now = Instant::now();
    session.finish(&job, proven(&job), now).unwrap();
    assert!(session.documents[&uri].report.is_some());
    let reference = project.uri("saved/prior.sql");
    fs::write(path, CHANGED).unwrap();
    open_buffer(&mut session, &reference, CHANGED, now);
    save(&mut session, &reference, now);
    assert!(session.documents[&uri].report.is_none());
    assert!(single(session.tick(now), &uri).diagnostics.is_empty());
}
