-- check: row_notes.toml => Proven
--   no text: NOTE
--   json: keys(/files/0) = ["bound", "query", "results"]
-- @law at_most_once(customers)
SELECT name FROM customers WHERE name IS NULL
