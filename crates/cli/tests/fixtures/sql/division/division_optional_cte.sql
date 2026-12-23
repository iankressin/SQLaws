-- @law safe_division()
WITH shares AS (
  SELECT c.customer_id, COALESCE(12 / o.quantity, 0) AS share
  FROM orders o JOIN customers c ON o.customer_id = c.customer_id
)
SELECT c.customer_id, s.share
FROM customers c LEFT JOIN shares s ON s.customer_id = c.customer_id
