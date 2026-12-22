use sqlws_frontend::sql_reference_table;

const README: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md");
const BEGIN: &str = "<!-- sql:begin -->\n";
const END: &str = "<!-- sql:end -->";

#[test]
fn readme_sql_table_equals_the_generated_reference() {
    let readme = std::fs::read_to_string(README).unwrap();
    let start = readme.find(BEGIN).expect("README has a sql:begin marker") + BEGIN.len();
    let end = readme.find(END).expect("README has a sql:end marker");
    for row in sql_reference_table().lines() {
        let framed = row.starts_with("| ") && row.ends_with(" |");
        assert!(framed && row.matches(" | ").count() == 1, "every row has two cells: {row}");
    }
    assert_eq!(
        readme.get(start..end).expect("README markers define a valid slice"),
        sql_reference_table(),
        "edit the registered dialect support rows, then copy sql_reference_table() into the README"
    );
}
