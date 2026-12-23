-- check: schema_numeric_unconstrained.toml => Violated
--   counterexample 0: /output/rows/0/cells/1 = "Null"
--   counterexample 0: /output/rows/0/cells/2/Int = 0
-- @law not_null(marker)
SELECT NULL AS marker, l.x, (SELECT COUNT(*) FROM t r WHERE r.x = l.x) AS n
FROM t l WHERE l.x IS NULL
