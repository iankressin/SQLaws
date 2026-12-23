-- check: derived_tables.toml => Proven
-- @law deterministic()
WITH t (id) AS (
    SELECT order_id, quantity FROM orders ORDER BY quantity DESC, order_id LIMIT 1
)
SELECT id FROM t
