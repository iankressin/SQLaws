-- check: row_notes.toml => Proven
--   no text: NOTE
--   json: keys(/files/0) = ["bound", "query", "results"]
-- @law unique(customer_id)
SELECT customer_id, COUNT(*) AS n FROM orders GROUP BY customer_id
