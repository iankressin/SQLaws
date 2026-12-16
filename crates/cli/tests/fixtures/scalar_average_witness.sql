-- check: schema_numeric_unconstrained.toml => Violated
-- @law not_null(marker)
SELECT NULL AS marker, y FROM t
WHERE y < (SELECT AVG(y) FROM t) AND y = (SELECT MIN(y) FROM t)
