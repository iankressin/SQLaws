-- check: division.toml => Proven, Proven
-- @law safe_division()
-- @law preserves_count(orders)
WITH shares AS (
  SELECT o.order_id, COALESCE(12 / NULLIF(o.quantity, 0), 0) AS share
  FROM orders o JOIN customers c ON o.customer_id = c.customer_id
)
SELECT o.order_id, s.share FROM orders o LEFT JOIN shares s ON s.order_id = o.order_id
