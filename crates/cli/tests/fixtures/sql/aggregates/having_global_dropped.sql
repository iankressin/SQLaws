-- check: having.toml => Proven, Proven
-- @law on_empty(no_rows)
-- @law not_null(units)
SELECT SUM(quantity) AS units FROM orders HAVING COUNT(*) > 0
