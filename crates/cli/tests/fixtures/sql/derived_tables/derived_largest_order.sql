-- check: derived_tables.toml => Proven, Proven, Proven
-- @law same_as("cte_largest_order.sql")
-- @law deterministic()
-- @law on_empty(no_rows)
SELECT id
FROM (
    SELECT order_id, quantity FROM orders ORDER BY quantity DESC, order_id LIMIT 1
) AS t (id)
