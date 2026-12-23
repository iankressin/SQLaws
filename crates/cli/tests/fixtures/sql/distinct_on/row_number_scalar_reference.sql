-- check: distinct_on.toml => Proven
-- @law deterministic()
SELECT c.customer_id, (SELECT COUNT(DISTINCT customer_id) FROM orders) AS buyers FROM customers c
