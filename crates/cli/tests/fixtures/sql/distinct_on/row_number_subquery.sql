-- check: distinct_on.toml => Proven
-- @law same_as("distinct_on_latest.sql")
SELECT latest.customer_id, latest.order_id
FROM (
  SELECT *, row_number() OVER (PARTITION BY customer_id ORDER BY placed_at DESC, order_id) AS rn
  FROM orders
) AS latest
WHERE 2 > latest.rn
