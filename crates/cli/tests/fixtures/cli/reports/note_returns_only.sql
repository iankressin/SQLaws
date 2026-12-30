-- check: row_notes.toml => Proven
--   no text: NOTE
--   json: keys(/files/0) = ["bound", "query", "results"]
-- @law returns(customer_id integer, name text)
SELECT c.customer_id, c.name
FROM customers c JOIN orders o ON o.customer_id = c.customer_id
WHERE o.order_id IS NULL
