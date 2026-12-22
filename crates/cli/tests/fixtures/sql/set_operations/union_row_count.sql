-- check: schema_set_operations.toml => Violated
-- @law same_as("two_row_counts.sql")
WITH u AS (SELECT order_id FROM payments UNION SELECT order_id FROM refunds)
SELECT COUNT(*) AS n FROM u
