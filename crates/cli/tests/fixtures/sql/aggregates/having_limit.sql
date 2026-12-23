-- check: having.toml --bound 2 => Proven
-- @law deterministic()
SELECT customer_id, COUNT(*) AS n FROM orders
GROUP BY customer_id HAVING COUNT(*) > 0 ORDER BY customer_id LIMIT 1
