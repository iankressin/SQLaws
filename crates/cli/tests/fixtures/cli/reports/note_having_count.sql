-- check: row_notes.toml => Proven
--   line: NOTE  no input up to 3 rows/table makes this query return a row. Check the joins and filters, or raise the bound.
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "never_returns_rows"
-- check: row_notes.toml --bound 4 => Violated
--   no text: NOTE
--   json: keys(/files/0) = ["bound", "query", "results"]
-- @law not_null(customer_id)
SELECT customer_id FROM orders GROUP BY customer_id HAVING COUNT(*) > 3
