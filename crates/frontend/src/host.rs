use std::collections::BTreeMap;

use sqlws_ir::{OutputSchema, RelationalExpression, ScalarExpression, ZeroDivisorSite};
use sqlws_laws::{Host, HostError, Relation, SqlText, TableRef};

use crate::lower::lower_condition;
use crate::schema::SchemaSpec;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionHost<'c> {
    pub(crate) schema: &'c SchemaSpec,
    pub(crate) zero_divisors: Option<&'c [ZeroDivisorSite]>,
    pub(crate) output: Option<&'c OutputSchema>,
    pub(crate) references: Option<&'c BTreeMap<String, RelationalExpression>>,
}

impl Host for SessionHost<'_> {
    fn zero_divisors(&self) -> Result<&[ZeroDivisorSite], HostError> {
        self.zero_divisors.ok_or(HostError::MissingOperands)
    }

    fn reference_names(&self) -> Vec<String> {
        self.references.into_iter().flat_map(BTreeMap::keys).cloned().collect()
    }

    fn reference(&self, name: &str) -> Result<Relation<'_>, HostError> {
        let plan = self
            .references
            .and_then(|r| r.get(name))
            .ok_or_else(|| HostError::UnknownReference(name.to_owned()))?;
        Ok(Relation::from_plan(self.schema.catalog(), plan.clone())?)
    }

    fn query_output<'a>(
        &'a self,
        _subject: &'a Relation<'_>,
    ) -> Result<&'a OutputSchema, HostError> {
        self.output.ok_or(HostError::MissingOutput)
    }

    fn relation(&self, name: &TableRef) -> Result<Relation<'_>, HostError> {
        let catalog = self.schema.catalog();
        let table = self.schema.session().resolve_table(catalog, &name.qualifier())?;
        Ok(Relation::from_table(catalog, &table)?)
    }

    fn predicate(
        &self,
        condition: &SqlText,
        over: &Relation<'_>,
    ) -> Result<ScalarExpression, HostError> {
        let refused =
            |reason: String| HostError::Condition { condition: condition.clone(), reason };
        let table = over.table().ok_or_else(|| refused("it needs the rows of a table".into()))?;
        lower_condition(condition.as_str(), self.schema, table, over.columns())
            .map_err(|error| refused(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::{IrError, RelationName, SchemaName, TableName};
    use sqlws_laws::{Host, HostError, Relation, SqlText, TableRef};

    use super::SessionHost;
    use crate::{Dialect, SchemaSpec, parse_schema_toml};

    const TABLES: &str = r#"
tables = [
    { name = "orders", columns = [
        { name = "quantity", type = "int" },
        { name = "amount", type = "numeric" },
        { name = "status", type = "text" },
        { name = "paid", type = "bool" },
        { name = "note", type = "opaque" },
    ] },
    { schema = "Sales", name = "Order Lines", columns = [
        { name = "Unit Price", type = "int" },
        { name = "start", type = "timestamptz" },
        { name = "end", type = "timestamptz" },
    ] },
]
"#;

    fn schema(session: &str) -> SchemaSpec {
        parse_schema_toml(&format!("{TABLES}\n[session]\n{session}")).expect("a valid schema")
    }

    fn read(schema: &SchemaSpec, table: &TableName, sql: &str) -> Result<String, String> {
        let host = SessionHost { schema, zero_divisors: None, output: None, references: None };
        let table = Relation::from_table(schema.catalog(), table).expect("a known table");
        let condition = host.predicate(&SqlText::new(sql).expect("SQL text"), &table);
        condition.map(|condition| condition.to_string()).map_err(|error| error.to_string())
    }

    #[test]
    fn missing_relations_keep_the_requested_qualifier_in_the_ir_error() {
        let schema = schema("search_path = [\"nope\"]");
        let host =
            SessionHost { schema: &schema, zero_divisors: None, output: None, references: None };
        for schema in [None, Some(SchemaName::new("billing"))] {
            let table = TableRef { schema, name: RelationName::new("orders") };
            let error = HostError::Ir(IrError::UnknownTable(table.qualifier()));
            assert_eq!(host.relation(&table).err(), Some(error));
        }
    }

    #[test]
    fn a_condition_reads_the_columns_of_one_row_as_a_where_clause_does() {
        let schema = schema("");
        let (orders, lines) =
            (TableName::public("orders"), TableName::qualified("Sales", "Order Lines"));
        let cases = [
            (&orders, "(quantity > 0)", "quantity > 0"),
            (&orders, "Quantity > 0 -- a comment", "quantity > 0"),
            (
                &orders,
                "orders.quantity > 0 AND public.orders.amount >= (0)::numeric",
                "(orders.quantity > 0) AND (public.orders.amount >= NUMERIC '0')",
            ),
            (&orders, "status IN ('open', 'paid')", "(status = 'open') OR (status = 'paid')"),
            (&orders, "paid", "paid"),
            (&orders, "NULL", "NULL"),
            (&lines, "\"Unit Price\" > 0", "Unit Price > 0"),
            (
                &lines,
                "\"Sales\".\"Order Lines\".\"Unit Price\" BETWEEN 1 AND 9",
                "(\"Sales\".\"Order Lines\".Unit Price >= 1) AND (\"Sales\".\"Order Lines\".Unit Price <= 9)",
            ),
            (
                &lines,
                "start > '2024-01-01 00:00:00+00'",
                "start > TIMESTAMPTZ '2024-01-01 00:00:00+00'",
            ),
            (
                &lines,
                "start = date_trunc('hour', start, 'UTC')",
                "(date_bin(INTERVAL '3600000000 microseconds', start, \
                 TIMESTAMP '2000-01-01 00:00:00')) = start",
            ),
            (
                &lines,
                "\"end\" = start + interval '1 hour'",
                "(start + INTERVAL '3600000000 microseconds') = end",
            ),
        ];
        for (table, sql, expected) in cases {
            assert_eq!(read(&schema, table, sql), Ok(expected.to_owned()), "{sql}");
        }
    }

    #[test]
    fn a_refused_condition_names_itself_and_the_reason() {
        let schema = schema("");
        let orders = TableName::public("orders");
        let subquery = "unsupported SQL construct: subquery in a condition on one row";
        let opaque = "unsupported SQL construct: NULL test on an opaque value without confirmed \
                      [session].opaque_nulls = \"scalar\"";
        let cases = [
            ("missing > 0", "unknown column `missing`"),
            ("\"Quantity\" > 0", "unknown column `Quantity`"),
            ("other.quantity > 0", "unknown column `other.quantity`"),
            ("ctid IS NOT NULL", "unknown column `ctid`"),
            ("quantity > (SELECT max(quantity) FROM orders)", subquery),
            ("quantity IN (SELECT quantity FROM orders)", subquery),
            ("EXISTS (SELECT 1 FROM orders)", subquery),
            (
                "sum(quantity) > 0",
                "unsupported SQL construct: aggregate `sum` in a condition on one row",
            ),
            ("sum(quantity) OVER () > 0", "unsupported SQL construct: window function (OVER)"),
            ("length(status) > 0", "unsupported SQL construct: function `length` outside SELECT"),
            (
                "now() > '2024-01-01'",
                "unsupported SQL construct: `now`, which depends on the current time",
            ),
            ("quantity > $1", "unsupported SQL construct: unsupported literal"),
            (
                "quantity > ?",
                "SQL parse error: sql parser error: Expected: an expression, found: ? at Line: 1, Column: 12",
            ),
            (
                "quantity > 0; DROP TABLE orders",
                "SQL parse error: sql parser error: Expected: EOF, found: ; at Line: 1, Column: 13",
            ),
            (
                "quantity > 0, paid",
                "SQL parse error: sql parser error: Expected: EOF, found: , at Line: 1, Column: 13",
            ),
            (
                "quantity >",
                "SQL parse error: sql parser error: Expected: an expression, found: EOF",
            ),
            (
                "status = 'open",
                "SQL parse error: Unterminated string literal at Line: 1, Column: 10",
            ),
            ("quantity", "predicate must have type BOOL, found INT"),
            ("0 < quantity < 5", "unsupported SQL construct: unparenthesized chained comparison"),
            (
                "status = ANY (ARRAY['open'::text, 'paid'::text])",
                "unsupported SQL construct: unsupported expression",
            ),
            ("note IS NOT NULL", opaque),
        ];
        for (sql, reason) in cases {
            let expected = format!("cannot use condition `{sql}`: {reason}");
            assert_eq!(read(&schema, &orders, sql), Err(expected), "{sql}");
        }
    }

    #[test]
    fn every_dialect_reads_a_condition_with_its_own_grammar() {
        for dialect in Dialect::registered() {
            let session = match dialect.name() {
                "presto" => "dialect = 'presto'\ncatalog = 'store'\nschema = 'public'",
                name => &format!("dialect = '{name}'"),
            };
            let columns = "{ name = 'quantity', type = 'int' }, { name = 'paid', type = 'bool' }";
            let schema = parse_schema_toml(&format!(
                "tables = [{{ schema = 'public', name = 'orders', columns = [{columns}] }}]\n\
                 [session]\n{session}"
            ));
            let (schema, orders) = (schema.expect("a schema"), TableName::public("orders"));
            let trailing = "cannot use condition `quantity > 0 x`: SQL parse error: sql parser \
                            error: Expected: EOF, found: x at Line: 1, Column: 14";
            let aggregate = "cannot use condition `sum(quantity) > 0`: unsupported SQL construct: \
                             aggregate `sum` in a condition on one row";
            let cases = [
                ("\"quantity\" > 0", Ok("quantity > 0")),
                ("Paid AND quantity <> 5", Ok("paid AND (quantity != 5)")),
                ("quantity > 0 x", Err(trailing)),
                ("sum(quantity) > 0", Err(aggregate)),
            ];
            for (sql, expected) in cases {
                let expected = expected.map(str::to_owned).map_err(str::to_owned);
                assert_eq!(read(&schema, &orders, sql), expected, "{dialect:?}");
            }
        }
    }
}
