-- check: row_notes.toml => Proven, Violated
--   line: NOTE  this query returns at most one row, so unique(units) cannot fail.
--   no text: no input up to
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "at_most_one_row"
-- @law unique(units)
-- @law not_null(units)
SELECT SUM(quantity) AS units FROM orders
