-- check: having.toml => Proven
-- @law safe_division()
SELECT 100 / COUNT(*) AS percent_each FROM orders HAVING COUNT(*) > 0
