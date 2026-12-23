-- check: having.toml => Proven
-- @law on_empty(zero)
SELECT COUNT(*) AS n FROM orders HAVING SUM(quantity) IS NULL
