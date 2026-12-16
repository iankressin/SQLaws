-- check: schema_numeric_unconstrained.toml => Violated
-- @law not_null(marker)
SELECT NULL AS marker, y FROM t
WHERE (SELECT COUNT(*) FROM t WHERE y <> y) = y
