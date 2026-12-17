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
fn named_inputs_share_assignments_and_fixed_values_remain_exact() {
    let mut input = request();
    let query = &mut input["queries"][0];
    query["sql"] = json!("SELECT id AS item FROM items WHERE id = $2 AND id = $1 AND id <> $3");
    query["parameters"] = json!([
        {"position":1,"name":"itemId"},
        {"position":2,"name":"itemId","nullable":false},
        {"position":3,"fixed":{"Int":"9007199254740993"}}
    ]);
    let result = exchange(&input.to_string(), ExitStatus::Pass);
    let first = &result["reports"][0];
    assert_eq!(first["parameters"][1]["shared_position"], 1);
    assert_eq!(first["parameters"][0]["nullable"], false);
    assert_eq!(first["parameters"][1]["name"], "itemId");
    assert_eq!(first["parameters"][0]["type"], "int");
    assert_eq!(first["parameters"][2]["fixed"]["Int"], "9007199254740993");
    let example = &first["results"][0]["outcome"]["Violated"]["counterexample"];
    assert!(example["parameters"]["1"]["Int"].is_string());
    assert_eq!(example["parameters"]["1"], example["parameters"]["2"]);
    assert_eq!(example["parameters"]["3"]["Int"], "9007199254740993");
}

#[test]
fn parsed_parameters_retain_the_supplied_text_and_the_checked_value() {
    let mut input = request();
    let query = &mut input["queries"][0];
    query["sql"] = json!("SELECT id AS item FROM items WHERE id < $1 AND id < $2 AND id < $3");
    query["parameters"] = json!([
        {"position":1,"name":"amount","type":"numeric"},
        {"position":2,"name":"amount","fixed":{"Text":"0007.000"}},
        {"position":3,"type":"numeric","fixed":{"Int":"9007199254740993"}}
    ]);
    let result = exchange(&input.to_string(), ExitStatus::Pass);
    let inputs = &result["reports"][0]["parameters"];
    for index in [0, 1] {
        assert_eq!(inputs[index]["parsed_from"], "0007.000");
        assert_eq!(inputs[index]["fixed"], json!({"Numeric":"7"}));
    }
    assert!(inputs[2].get("parsed_from").is_none());
    assert_eq!(inputs[2]["fixed"], json!({"Numeric":"9007199254740993"}));
}

#[test]
fn malformed_fixed_inputs_do_not_become_symbolic() {
    for invalid in [
        json!({"position":0}),
        json!({"position":1,"fixed":null}),
        json!({"position":1,"fixed":{"Int":42}}),
        json!({"position":1,"fixed":{"Int":"9223372036854775808"}}),
        json!({"position":1,"fixed":{"Bool":true}}),
        json!({"position":1,"type":"unknown"}),
        json!({"position":1,"fixed":"Null","nullable":false}),
    ] {
        let mut input = request();
        input["queries"][0]["sql"] = json!("SELECT id AS item FROM items WHERE id = $1");
        input["queries"][0]["parameters"] = json!([invalid]);
        let reply = exchange(&input.to_string(), ExitStatus::Error);
        assert!(reply["error"]["message"].is_string());
    }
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
