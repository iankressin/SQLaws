-- check: division.toml => Proven, Violated, Violated
-- @law safe_division()
-- @law deterministic()
-- @law preserves_count(orders)
SELECT order_id FROM orders ORDER BY quantity / 2 LIMIT 1
