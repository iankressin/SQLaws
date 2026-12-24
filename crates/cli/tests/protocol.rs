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
fn omitted_and_null_sessions_keep_the_default_dialect() {
    let mut input = request();
    input["queries"][0]["sql"] = json!("SELECT id AS item FROM items WHERE FALSE");
    let expected = exchange(&input.to_string(), ExitStatus::Pass);
    for session in [Value::Null, json!({}), json!({"dialect": "postgres"})] {
        input["schema"]["session"] = session;
        let actual = exchange(&input.to_string(), ExitStatus::Pass);
        assert_eq!(actual, expected);
    }
}

#[test]
fn single_catalog_queries_and_application_axioms_share_the_schema_in_both_wire_forms() {
    let adapter = json!({
        "session":{"dialect":"presto", "catalog":"store", "schema":"sales"},
        "tables":[{"name":"offers","columns":[
            {"name":"id","type":"int","nullable":false},
            {"name":"amount","type":"numeric(3,2)","nullable":false}
        ]}]
    });
    let file = json!({"toml":include_str!("fixtures/sql/presto/presto.toml")});
    for schema in [file, adapter] {
        let mut input = json!({
            "version":1, "schema":schema,
            "axioms":[{"kind":"unique", "table":"OFFERS", "columns":["ID"]}],
            "queries":[{
                "sql":"SELECT CAST(? AS BIGINT) AS tag, o.amount AS total FROM store.sales.offers o WHERE o.id = ?",
                "bound":2,
                "projection":[{"field":"totalValue","column":"TOTAL"}],
                "parameters":[{"position":2,"type":"int","fixed":{"Int":"42"}}],
                "laws":[{"kind":"finite","column":"TOTAL"},{"kind":"not_null","column":"tag"}]
            }]
        });
        let reply = exchange(&input.to_string(), ExitStatus::Pass);
        let report = &reply["reports"][0];
        assert_eq!(report["assumptions"][0]["label"]["on"], "sales.offers");
        assert_eq!(report["results"][0]["outcome"]["Proven"]["bound"], 2);
        let example = &report["results"][1]["outcome"]["Violated"]["counterexample"];
        assert_eq!(example["parameters"], json!({"1":"Null","2":{"Int":"42"}}));
        assert_eq!(example["inputs"]["sales.offers"]["rows"][0]["cells"][0]["Int"], "42");
        input["queries"][0]["sql"] = json!("SELECT id FROM wrong.sales.offers");
        let refusal = exchange(&input.to_string(), ExitStatus::Error);
        assert!(refusal["error"]["message"].as_str().unwrap().contains("cross-catalog"));
        assert!(refusal.get("reports").is_none());
    }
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
fn independent_limit_choices_and_empty_aggregates_use_the_declared_parameters() {
    let mut input = request();
    input["queries"] = json!([
        {
            "sql":"SELECT id FROM items WHERE id = $1 ORDER BY id LIMIT 1",
            "laws":[{"kind":"deterministic"}, {"kind":"returns","output":[["id","int"]]}]
        },
        {
            "sql":"SELECT COALESCE(SUM(id), $1) AS amount FROM items",
            "parameters":[{"position":1,"type":"int","fixed":{"Int":"0"}}],
            "laws":[{"kind":"on_empty","expected":"zero"}]
        }
    ]);
    let reply = exchange(&input.to_string(), ExitStatus::Pass);
    let reports = &reply["reports"];
    assert_eq!(reports[0]["parameters"][0]["type"], "int");
    for (query, result) in [(0, 0), (0, 1), (1, 0)] {
        assert!(reports[query]["results"][result]["outcome"]["Proven"].is_object(), "{reply}");
    }
    input["queries"][1]["parameters"][0]["fixed"] = json!({"Int":"1"});
    let reply = exchange(&input.to_string(), ExitStatus::Pass);
    let example = &reply["reports"][1]["results"][0]["outcome"]["Violated"]["counterexample"];
    assert_eq!(example["inputs"]["public.items"]["rows"], json!([]));
    assert_eq!(example["parameters"]["1"]["Int"], "1");
}

#[test]
fn operand_assignments_replay_when_the_filter_removes_every_row() {
    let mut input = request();
    input["queries"] = json!([{
        "sql":"SELECT $3 / $1 AS ratio FROM items WHERE id = $2 AND FALSE",
        "parameters":[
            {"position":1, "name":"divisor", "type":"int"},
            {"position":2, "name":"divisor"},
            {"position":3, "type":"int", "fixed":{"Int":"9007199254740993"}}
        ],
        "laws":[{"kind":"safe_division"}]
    }]);
    let verify = |request: &Value| {
        let reply = exchange(&request.to_string(), ExitStatus::Pass);
        reply["reports"][0]["results"][0]["outcome"]["Violated"]["division"].clone()
    };
    let evidence = verify(&input);
    assert_eq!(
        evidence["parameters"],
        json!({
            "1":{"Int":"0"}, "2":{"Int":"0"}, "3":{"Int":"9007199254740993"}
        })
    );
    assert_eq!(
        evidence["operands"]["rows"][0]["cells"],
        json!([
            {"Int":"9007199254740993"}, {"Int":"0"}
        ])
    );
    input["queries"][0]["parameters"][0]["fixed"] = evidence["parameters"]["1"].clone();
    assert_eq!(verify(&input), evidence);
    input["queries"][0]["parameters"][2].as_object_mut().unwrap().remove("type");
    let error = exchange(&input.to_string(), ExitStatus::Error);
    assert!(error["error"]["message"].as_str().unwrap().contains("parameter $3 has no type"));
}

#[test]
fn a_nullable_parameter_can_remove_a_column_from_a_nullif_guard() {
    let mut input = request();
    input["queries"] = json!([{
        "sql":"SELECT 100 / NULLIF($1, id + $2) AS ratio FROM items WHERE FALSE",
        "parameters":[{"position":1,"type":"int"},{"position":2,"type":"int"}],
        "laws":[{"kind":"safe_division"}]
    }]);
    let error = exchange(&input.to_string(), ExitStatus::Error);
    assert!(error["error"]["message"].as_str().unwrap().contains("before reading rows"));
    for (value, violated) in [(json!("Null"), true), (json!({"Int":"0"}), false)] {
        input["queries"][0]["parameters"][1]["fixed"] = value;
        let reply = exchange(&input.to_string(), ExitStatus::Pass);
        let outcome = &reply["reports"][0]["results"][0]["outcome"];
        if violated {
            let assignments = &outcome["Violated"]["division"]["parameters"];
            assert_eq!(assignments, &json!({"1":{"Int":"0"}, "2":"Null"}));
        } else {
            assert!(outcome["Proven"].is_object(), "{outcome}");
        }
    }
}

#[test]
fn nullable_divisors_respect_the_fallback_and_the_null_guard() {
    for (denominator, fixed, violated) in [
        ("COALESCE($1, 0)", json!("Null"), true),
        ("COALESCE($1, 0)", json!({"Int":"0"}), true),
        ("NULLIF($1, 0)", json!({"Int":"0"}), false),
        ("$1", json!({"Int":"5"}), false),
    ] {
        let mut input = request();
        input["queries"] = json!([{
            "sql":format!("SELECT 100 / {denominator} AS ratio FROM items"),
            "parameters":[{"position":1, "type":"int", "fixed":fixed}],
            "laws":[{"kind":"safe_division"}]
        }]);
        let reply = exchange(&input.to_string(), ExitStatus::Pass);
        let outcome = &reply["reports"][0]["results"][0]["outcome"];
        if violated {
            assert_eq!(outcome["Violated"]["division"]["parameters"]["1"], fixed);
        } else {
            assert!(outcome["Proven"].is_object(), "{reply}");
        }
    }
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

#[test]
fn an_inconclusive_law_fails_the_request_even_beside_a_failed_law_or_query() {
    let failed = json!({"kind":"unique","columns":["customer_id"]});
    let undecided = json!({"kind":"finite","column":"fee"});
    let query = |laws: &[&Value]| {
        json!({
            "sql": "SELECT customer_id, fee, fee::numeric(10,2) AS rounded FROM orders \
                    WHERE fee <> 'NaN'::numeric",
            "laws": laws
        })
    };
    let request = |queries: &[Value]| {
        json!({
            "version": 1,
            "schema": {"tables": [{"name":"orders","columns":[
                {"name":"customer_id","type":"int","nullable":false},
                {"name":"fee","type":"numeric","nullable":false}
            ]}]},
            "queries": queries
        })
        .to_string()
    };
    let decided = exchange(&request(&[query(&[&failed])]), ExitStatus::Pass);
    assert!(decided["reports"][0]["results"][0]["outcome"]["Violated"].is_object());
    for queries in [
        vec![query(&[&undecided])],
        vec![query(&[&failed, &undecided])],
        vec![query(&[&failed]), query(&[&undecided])],
    ] {
        let reply = exchange(&request(&queries), ExitStatus::Error);
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains("inconclusive: a rounding cast"), "{message}");
        assert!(reply.get("reports").is_none());
    }
}
