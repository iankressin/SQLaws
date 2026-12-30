-- check: row_notes.toml => Proven, Proven
--   line: NOTE  no input up to 3 rows/table makes this query return a row. Check the joins and filters, or raise the bound.
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "never_returns_rows"
-- @law not_null(customer_id)
-- @law at_most_once(customers)
SELECT customer_id FROM orders
WHERE placed_at >= '2026-03-09+00' AND placed_at < '2026-03-02+00'
