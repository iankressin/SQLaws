-- check: distinct_on.toml => Proven
-- @law deterministic()
SELECT latest.customer_id, latest.order_id,
       (SELECT COUNT(*) FROM payments p WHERE p.order_id = latest.order_id) AS payments
FROM (
  SELECT DISTINCT ON (customer_id) customer_id, order_id FROM orders
  ORDER BY customer_id, placed_at DESC, order_id
) AS latest
WHERE latest.order_id > (SELECT MIN(order_id) FROM payments)
