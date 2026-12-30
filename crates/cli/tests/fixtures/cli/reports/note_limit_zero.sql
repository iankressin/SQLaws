-- check: row_notes.toml => Proven
--   line: NOTE  no input up to 3 rows/table makes this query return a row. Check the joins, filters and limits.
--   no text: raise the bound
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "never_returns_rows"
-- @law unique(order_id)
SELECT order_id FROM orders ORDER BY order_id LIMIT 0
