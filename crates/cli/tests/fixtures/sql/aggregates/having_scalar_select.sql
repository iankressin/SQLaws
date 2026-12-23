-- check: having.toml => Proven
-- @law same_as("having_scalar_select_cte.sql")
SELECT (SELECT COUNT(*) FROM payments) AS paid FROM orders HAVING COUNT(*) > 1
