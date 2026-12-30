-- check: row_notes.toml => Proven
--   no text: NOTE
--   json: keys(/files/0) = ["bound", "query", "results"]
-- @law unique(customer_id)
SELECT c.customer_id, c.name
FROM customers c LEFT JOIN orders o ON o.customer_id = c.customer_id
WHERE o.order_id IS NULL
