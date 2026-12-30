-- check: row_notes.toml => Proven
--   line: NOTE  no input up to 3 rows/table makes this query return a row. Check the joins and filters, or raise the bound.
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "never_returns_rows"
-- check: row_notes.toml with axioms = [] => Proven
--   no text: NOTE
--   json: keys(/files/0) = ["bound", "query", "results"]
-- @law not_null(customer_id)
SELECT a.customer_id
FROM customers a JOIN customers b ON a.customer_id = b.customer_id AND a.name <> b.name
