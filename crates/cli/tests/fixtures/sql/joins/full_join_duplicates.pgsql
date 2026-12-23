WITH per_order AS (
  SELECT order_id, COUNT(payment_id) AS matches
  FROM orders JOIN payments USING (order_id)
  GROUP BY order_id
)
SELECT order_id, matches FROM per_order WHERE matches = 4
