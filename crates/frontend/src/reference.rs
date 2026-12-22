use crate::Dialect;

/// The README support table, in registration order.
#[must_use]
pub fn sql_reference_table() -> String {
    let mut table = String::from("| Supported | Explicitly Rejected (Exit 2) |\n| :--- | :--- |\n");
    for dialect in Dialect::registered() {
        table.push_str(dialect.support());
    }
    table
}
