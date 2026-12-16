-- check: schema.toml => Violated
-- @law not_null(marker)
WITH means AS (
  SELECT AVG(amount) AS mean_value, COUNT(*) AS n, SUM(amount) AS total
  FROM orders WHERE amount IN (100000000000000000, 100000000000000001)
)
SELECT NULL AS marker FROM means
WHERE n = 2 AND total = 200000000000000001 AND mean_value = 100000000000000001
