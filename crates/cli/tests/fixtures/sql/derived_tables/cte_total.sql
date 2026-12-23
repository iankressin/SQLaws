-- check: derived_tables.toml => Proven
-- @law on_empty(zero)
WITH t AS (SELECT COUNT(*) AS n FROM orders) SELECT t.n FROM t
