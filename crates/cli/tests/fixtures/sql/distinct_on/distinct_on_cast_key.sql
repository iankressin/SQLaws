-- check: distinct_on.toml => Proven, Violated
-- @law same_as("row_number_cast_key.sql")
-- @law same_as("distinct_on_uncast_key.sql")
SELECT DISTINCT ON (whole) unit_price::int AS whole, order_id
FROM orders
ORDER BY whole, order_id
