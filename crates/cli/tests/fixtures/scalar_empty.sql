-- check: schema_numeric_unconstrained.toml => Proven
-- @law not_null(marker)
SELECT NULL AS marker FROM t
WHERE NOT (y = (SELECT y FROM t WHERE y <> y ORDER BY x LIMIT 1))
