-- check: derived_tables.toml => Proven, Proven, Proven
-- @law same_as("cte_order_counts.sql")
-- @law unique(customer_id)
-- @law on_empty(no_rows)
SELECT c.customer_id, t.n
FROM customers c
JOIN (
    SELECT customer_id, COUNT(order_id) AS n FROM orders GROUP BY customer_id
) t ON t.customer_id = c.customer_id
