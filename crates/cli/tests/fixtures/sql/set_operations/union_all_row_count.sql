-- check: schema_set_operations.toml => Proven
-- @law same_as("two_row_counts.sql")
WITH u AS (SELECT order_id FROM payments UNION ALL SELECT order_id FROM refunds)
SELECT COUNT(*) AS n FROM u
