-- check: row_notes.toml tests/fixtures/note_left_join.sql => Proven, Proven
--   line: NOTE  no input up to 3 rows/table makes this query return a row. Check the joins and filters, or raise the bound.
--   json: keys(/files/0) = ["bound", "query", "results"]
--   json: keys(/files/1) = ["bound", "notes", "query", "results"]
-- @law deterministic()
SELECT c.customer_id, c.name
FROM customers c JOIN orders o ON o.customer_id = c.customer_id
WHERE o.order_id IS NULL
