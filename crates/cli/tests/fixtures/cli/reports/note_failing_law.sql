-- check: row_notes.toml => Violated, Proven
--   line: NOTE  no input up to 3 rows/table makes this query return a row. Check the joins and filters, or raise the bound.
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "never_returns_rows"
-- @law preserves_count(customers)
-- @law not_null(name)
SELECT c.customer_id, c.name
FROM customers c JOIN orders o ON o.customer_id = c.customer_id
WHERE o.order_id IS NULL
