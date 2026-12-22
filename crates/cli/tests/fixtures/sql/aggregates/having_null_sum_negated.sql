-- check: having.toml => Proven
-- @law not_null(units)
SELECT customer_id, SUM(quantity) AS units
FROM returned_items GROUP BY customer_id HAVING NOT (SUM(quantity) > 0)
