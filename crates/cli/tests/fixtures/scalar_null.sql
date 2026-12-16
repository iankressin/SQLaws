-- check: schema_numeric_unconstrained.toml => Proven
-- @law not_null(marker)
SELECT NULL AS marker FROM t WHERE y <> (SELECT MAX(y) FROM t WHERE y IS NULL)
