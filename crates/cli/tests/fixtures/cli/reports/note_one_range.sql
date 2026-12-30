-- check: row_notes.toml => Proven
--   line: NOTE  this query returns at most one row, so no_overlap(first_at, last_at) cannot fail.
--   json: len(/files/0/notes) = 1
--   json: /files/0/notes/0/kind = "at_most_one_row"
-- @law no_overlap(first_at, last_at)
SELECT MIN(placed_at) AS first_at, MAX(placed_at) AS last_at FROM orders
