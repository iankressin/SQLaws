-- check: row_notes.toml => Proven, Proven
--   line: PASS  unique(customer_id)  [proven up to 3 rows/table]
--   line: NOTE  no input up to 3 rows/table makes this query return a row. Check the joins and filters, or raise the bound.
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "never_returns_rows"
--   json: /files/0/notes/0/text = "no input up to 3 rows/table makes this query return a row. Check the joins and filters, or raise the bound."
-- check: row_notes.toml --bound 1 => Proven, Proven
--   line: NOTE  no input up to 1 row/table makes this query return a row. Check the joins and filters, or raise the bound.
-- @law unique(customer_id)
-- @law at_most_once(orders)
SELECT c.customer_id, c.name
FROM customers c JOIN orders o ON o.customer_id = c.customer_id
WHERE o.order_id IS NULL
