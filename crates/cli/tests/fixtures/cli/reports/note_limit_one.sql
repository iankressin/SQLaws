-- check: row_notes.toml => Proven
--   line: NOTE  this query returns at most one row, so unique(customer_id) cannot fail.
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "at_most_one_row"
-- @law unique(customer_id)
SELECT customer_id FROM orders ORDER BY order_id LIMIT 1
