#![cfg(test)]

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use sqlws::ExitStatus;

fn exchange(request: &str, status: ExitStatus) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sqlws"))
        .arg("verify-json")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(request.as_bytes()).unwrap();
    let reply = child.wait_with_output().unwrap();
    assert_eq!(reply.status.code(), Some(status as i32), "{reply:?}");
    assert!(reply.stderr.is_empty(), "{reply:?}");
    let body: Value = serde_json::from_slice(&reply.stdout).unwrap();
    assert_eq!(body["version"], 1);
    body
}

fn request() -> Value {
    json!({
        "version": 1,
        "schema": {"tables": [{"name":"items","columns":[{"name":"id","type":"int","nullable":true}]}]},
        "queries": [{
            "sql": "SELECT id AS item FROM items",
            "name": "lookup",
            "bound": 2,
            "projection": [{"field":"itemId","column":"item"}],
            "laws": [{"kind":"unique","columns":["item"]},{"kind":"not_null","column":"item"}]
        }]
    })
}

#[test]
fn adapter_assumptions_and_application_reasons_reach_the_report() {
    let mut input = request();
    input["schema"]["axioms"] = json!([{"kind":"not_null","table":"items","column":"id"}]);
    input["axioms"] =
        json!([{"kind":"unique","table":"items","columns":["id"],"because":"One row per item"}]);
    let reply = exchange(&input.to_string(), ExitStatus::Pass);
    let report = &reply["reports"][0];
    assert_eq!(report["schema_source"], "adapter");
    assert_eq!(report["assumptions"][0]["source"], "adapter");
    assert_eq!(report["assumptions"][1]["source"], "application");
    assert_eq!(report["assumptions"][1]["because"], "One row per item");
    assert_eq!(report["results"][0]["outcome"]["Proven"]["bound"], 2);
    assert_eq!(report["results"][1]["outcome"]["Proven"]["bound"], 2);
}

#[test]
fn a_violation_reports_rows_and_witness_and_does_not_abort_the_batch() {
    let mut input = request();
    input["queries"].as_array_mut().unwrap().push(json!({
        "name":"empty", "sql":"SELECT id FROM items WHERE FALSE",
        "laws":[{"kind":"not_null","column":"id"}]
    }));
    let reply = exchange(&input.to_string(), ExitStatus::Pass);
    let first = &reply["reports"][0];
    assert_eq!(first["name"], "lookup");
    let violated = &first["results"][1]["outcome"]["Violated"];
    assert_eq!(violated["counterexample"]["output"]["rows"][0]["cells"][0], "Null");
    assert!(violated["witness"]["row"]["cells"].is_array());
    assert_eq!(reply["reports"][1]["name"], "empty");
    assert!(reply["reports"][1]["results"][0]["outcome"]["Proven"].is_object());
}

#[test]
fn descriptor_and_operand_evidence_retain_their_shapes_and_exact_values() {
    let mut input = request();
    input["queries"] = json!([
        {"sql":"SELECT id FROM items", "laws":[{"kind":"returns", "output":2}]},
        {"sql":"SELECT 9007199254740993 / id AS ratio FROM items", "laws":[{"kind":"safe_division"}]}
    ]);
    let reply = exchange(&input.to_string(), ExitStatus::Pass);
    let reports = &reply["reports"];
    let descriptor = &reports[0]["results"][0]["outcome"]["Violated"];
    assert_eq!(descriptor["schema"]["columns"][0]["name"], "id");
    assert!(descriptor.get("witness").is_none());
    assert!(descriptor.get("counterexample").is_none());
    let violation = &reports[1]["results"][0]["outcome"]["Violated"];
    let operands = &violation["division"]["operands"];
    assert_eq!(operands["columns"], json!(["numerator", "denominator"]));
    assert_eq!(operands["rows"][0], violation["witness"]["row"]);
    assert_eq!(operands["rows"][0]["cells"][0]["Int"], "9007199254740993");
    assert!(violation.get("counterexample").is_none());

    input["queries"][1]["projection"] = json!([{"field":"ratio","column":"ratio"}]);
    let refused = exchange(&input.to_string(), ExitStatus::Error);
    assert!(refused["error"]["message"].as_str().unwrap().contains("only operands"));
    assert!(refused.get("reports").is_none());
}

#[test]
fn explicit_toml_accepts_key_pairs_and_preserves_exact_integers() {
    let input = json!({
        "version":1,
        "schema":{"toml":include_str!("fixtures/schemas/schema.toml")},
        "queries":[{
            "sql":"SELECT order_id, 9007199254740993 AS total FROM orders",
            "laws":[
                {"kind":"preserves_count","input_table":"payments","output_column":"total","by":[["order_id","order_id"]]},
                {"kind":"unique","columns":["total"]}
            ]
        }]
    });
    let reply = exchange(&input.to_string(), ExitStatus::Pass);
    let report = &reply["reports"][0];
    assert_eq!(report["schema_source"], "schema");
    assert!(report["results"][0]["outcome"]["Violated"].is_object());
    let duplicate = &report["results"][1]["outcome"]["Violated"]["counterexample"]["output"];
    assert_eq!(duplicate["rows"][0]["cells"][1]["Int"], "9007199254740993");
}

#[test]
fn errors_are_machine_readable_and_never_return_partial_reports() {
    for (pointer, value) in [
        ("/version", json!(2)),
        ("/schema", json!({"toml":"bad schema"})),
        ("/schema", json!({"toml":"", "tables":[]})),
        ("/queries", json!([])),
        ("/queries/0/bound", json!(0)),
        ("/queries/0/laws", json!([])),
        ("/queries/0/laws", json!([{"kind":"not_null","column":"item","misspelled":true}])),
        ("/queries/0/projection/0/column", json!("typo")),
        ("/queries/0/sql", json!("-- @law unique(item)\nSELECT id AS item FROM items")),
    ] {
        let mut input = request();
        *input.pointer_mut(pointer).unwrap() = value;
        let reply = exchange(&input.to_string(), ExitStatus::Error);
        assert!(reply["error"]["message"].is_string(), "{input} => {reply}");
        assert!(reply.get("reports").is_none());
    }
    let reply = exchange("{", ExitStatus::Error);
    assert!(reply["error"]["message"].is_string());
}
