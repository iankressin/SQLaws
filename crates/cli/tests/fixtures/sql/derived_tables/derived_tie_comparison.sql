-- @law same_as("derived_largest_order.sql")
SELECT id FROM (SELECT order_id FROM orders ORDER BY quantity LIMIT 1) AS t (id)
