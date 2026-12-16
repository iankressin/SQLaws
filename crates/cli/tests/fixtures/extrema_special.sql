-- check: schema_numeric_unconstrained.toml => Violated
--   counterexample 0: /output/rows/0/cells/1/Numeric = "-Infinity"
--   counterexample 0: /output/rows/0/cells/2/Numeric = "NaN"
-- @law not_null(marker)
WITH bounds AS (
  SELECT MIN(x) AS lo, MAX(x) AS hi, COUNT(DISTINCT x) AS n
  FROM t WHERE x IN ('-Infinity'::numeric, 'Infinity'::numeric, 'NaN'::numeric)
)
SELECT NULL AS marker, lo, hi FROM bounds
WHERE lo = '-Infinity'::numeric AND hi = 'NaN'::numeric AND n = 3
