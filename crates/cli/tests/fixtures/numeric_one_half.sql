-- check: schema_numeric_unconstrained.toml => Violated
-- @law not_null(y)
SELECT y
FROM t
WHERE x + x = 1
