-- check: derived_tables.toml => Proven
-- @law unique(id)
SELECT id, n
FROM (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id) AS t (id, n)
