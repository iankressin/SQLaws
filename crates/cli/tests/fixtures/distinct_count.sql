-- check: schema.toml => Violated, Proven, Proven
-- @law unique(n)
-- @law unique(all_n)
-- @law not_null(n)
SELECT o.order_id, COUNT(DISTINCT p.amount) AS n, COUNT(ALL p.amount) AS all_n
FROM orders o JOIN orders p ON o.order_id <= p.order_id
GROUP BY o.order_id
