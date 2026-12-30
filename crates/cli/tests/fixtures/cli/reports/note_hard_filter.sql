-- check: row_notes.toml => Proven
--   no text: NOTE
--   json: keys(/files/0) = ["bound", "query", "results"]
-- @law not_null(order_id)
SELECT order_id FROM orders
WHERE order_id * order_id * order_id + customer_id * customer_id * customer_id
    = quantity * quantity * quantity
  AND order_id > 0 AND customer_id > 0 AND quantity > 0
