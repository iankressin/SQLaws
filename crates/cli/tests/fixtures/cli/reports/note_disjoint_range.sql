-- check: row_notes.toml => Proven
--   line: NOTE  no input up to 3 rows/table makes this query return a row. Check the joins and filters, or raise the bound.
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "never_returns_rows"
-- @law finite(amount)
SELECT amount FROM orders WHERE quantity > 5 AND quantity < 3
