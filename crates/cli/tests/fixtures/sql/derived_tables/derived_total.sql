-- check: derived_tables.toml => Proven, Proven, Proven
-- @law same_as("cte_total.sql")
-- @law on_empty(zero)
-- @law returns(n bigint)
SELECT t.n FROM (SELECT COUNT(*) AS n FROM orders) t
