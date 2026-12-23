-- check: schema_scalar.toml => Proven
-- @law returns(columns = 1)
WITH counts AS (
  SELECT c.customer_id, COUNT(o.order_id) AS n
  FROM customers c LEFT JOIN orders o ON o.customer_id = c.customer_id
  GROUP BY c.customer_id
)
SELECT customer_id FROM counts WHERE n < 3
