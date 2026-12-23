-- check: distinct_on.toml => Proven, Violated
-- @law same_as("distinct_on_reads_scalar.sql")
-- @law same_as("distinct_on_scalar_before_cutoff.sql")
SELECT latest.customer_id, latest.order_id,
       (SELECT COUNT(*) FROM payments p WHERE p.order_id = latest.order_id) AS payments
FROM (
  SELECT customer_id, order_id,
         row_number() OVER (PARTITION BY customer_id ORDER BY placed_at DESC, order_id) AS rn
  FROM orders
) AS latest
WHERE rn = 1 AND latest.order_id > (SELECT MIN(order_id) FROM payments)
