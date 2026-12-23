-- check: nullable_orders.toml => Proven
-- @law returns(columns = 4)
WITH everyone AS (SELECT customer_id, COUNT(*) AS n FROM orders GROUP BY customer_id),
large AS (SELECT customer_id, COUNT(*) AS n FROM orders WHERE quantity > 1 GROUP BY customer_id),
small AS (SELECT customer_id, COUNT(*) AS n FROM orders WHERE quantity <= 1 GROUP BY customer_id)
SELECT e.customer_id, COALESCE(l.n, 0) AS large, COALESCE(s.n, 0) AS small, e.n
FROM everyone e
LEFT JOIN large l ON l.customer_id = e.customer_id OR (l.customer_id IS NULL AND e.customer_id IS NULL)
LEFT JOIN small s ON s.customer_id = e.customer_id OR (s.customer_id IS NULL AND e.customer_id IS NULL)
