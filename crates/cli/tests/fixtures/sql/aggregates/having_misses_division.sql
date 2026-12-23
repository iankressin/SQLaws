-- check: having.toml => Violated
--   text: division by zero in 100 / COUNT(*) (numerator = 100, denominator = 0)
-- @law safe_division()
SELECT 100 / COUNT(*) AS percent_each FROM orders HAVING COUNT(*) >= 0
