-- @law safe_division()
SELECT order_id FROM orders WHERE quantity = 0 OR unit_price / quantity > 10
