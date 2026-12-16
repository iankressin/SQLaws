-- check: schema_numeric_unconstrained.toml => Violated
--   counterexample 0: /output/rows/0/cells/1/Int = 0
-- @law not_null(marker)
SELECT NULL AS marker, y FROM t
WHERE (SELECT COUNT(*) FROM t WHERE y <> y) = y
