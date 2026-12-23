-- check: division.toml => Violated
--   text: division by zero in unit_price / quantity
-- @law safe_division()
SELECT order_id FROM orders WHERE quantity > 0 AND unit_price / quantity > 10
