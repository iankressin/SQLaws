-- check: numeric_columns.toml => Proven
-- @law on_empty(null)
SELECT AVG(a) AS mean FROM t WHERE f
