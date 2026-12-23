-- check: derived_tables.toml => Proven, Proven, Proven
-- @law returns(id integer, n bigint)
-- @law same_as("derived_column_list.sql")
-- @law preserves_count(orders -> n)
WITH t (id, n) AS (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id)
SELECT id, n FROM t
