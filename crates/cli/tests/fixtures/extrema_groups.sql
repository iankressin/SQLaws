-- check: schema_numeric_unconstrained.toml => Violated, Proven
-- @law not_null(marker)
-- @law not_null(lo)
WITH g AS (
  SELECT y, MIN(DISTINCT x) AS lo, MAX(ALL x) AS hi, COUNT(x) AS n
  FROM t GROUP BY y ORDER BY MAX(x) DESC NULLS LAST LIMIT 1
)
SELECT NULL AS marker, lo FROM g WHERE n = 2 AND hi = lo
