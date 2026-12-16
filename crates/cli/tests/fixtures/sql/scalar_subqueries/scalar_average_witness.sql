-- check: schema_numeric_unconstrained.toml => Violated
--   counterexample 0: len(/inputs/public.t/rows) = 2
-- @law not_null(marker)
SELECT NULL AS marker, y FROM t
WHERE y < (SELECT AVG(y) FROM t) AND y = (SELECT MIN(y) FROM t)
