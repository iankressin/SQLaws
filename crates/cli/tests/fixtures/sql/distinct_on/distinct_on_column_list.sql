-- check: distinct_on.toml => Proven
-- @law same_as("distinct_on_latest.sql")
SELECT latest.c, latest.o
FROM (
  SELECT DISTINCT ON (customer_id) customer_id, order_id FROM orders
  ORDER BY customer_id, placed_at DESC, order_id
) AS latest (c, o)
