-- check: numeric_columns.toml => Proven
-- @law same_as("filtered_average_where.sql")
SELECT AVG(a) FILTER (WHERE f) AS mean FROM t
