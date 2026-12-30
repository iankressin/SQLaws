-- check: row_notes.toml => Proven
--   no text: NOTE
--   json: keys(/files/0) = ["bound", "query", "results"]
-- @law not_null(order_id)
SELECT order_id, amount::int AS units FROM orders WHERE amount = 'NaN'
