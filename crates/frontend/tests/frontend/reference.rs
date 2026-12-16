use std::fs;

use sqlws_frontend::sql_reference_table;

const README: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md");
const BEGIN: &str = "<!-- sql:begin -->\n";
const END: &str = "<!-- sql:end -->";

#[test]
fn readme_sql_table_equals_the_generated_reference() {
    let readme = fs::read_to_string(README).unwrap();
    let start = readme.find(BEGIN).expect("README has a sql:begin marker") + BEGIN.len();
    let end = readme.find(END).expect("README has a sql:end marker");
    assert_eq!(
        &readme[start..end],
        sql_reference_table(),
        "edit crates/frontend/src/reference.rs, then copy sql_reference_table() into the README"
    );
}
