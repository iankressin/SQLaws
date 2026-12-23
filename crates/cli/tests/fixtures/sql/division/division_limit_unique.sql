-- check: division.toml => Violated, Proven
--   text: division by zero in 12 / quantity
-- @law safe_division()
-- @law deterministic()
SELECT order_id, 12 / quantity AS share FROM orders ORDER BY share, order_id LIMIT 1
