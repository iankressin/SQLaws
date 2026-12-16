-- check: schema_numeric_unconstrained.toml => Proven
-- @law not_null(y)
SELECT y FROM t WHERE x + x + x = 1
