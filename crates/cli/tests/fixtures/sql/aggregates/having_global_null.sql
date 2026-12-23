-- check: having.toml => Proven
-- @law on_empty(no_rows)
SELECT COUNT(*) AS n FROM orders HAVING NOT (SUM(quantity) > 0)
