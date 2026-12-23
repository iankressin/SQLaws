WITH cast_rows AS (
  SELECT customer_id, returned, unit_price::int AS whole, quantity::numeric(10,2) AS amount,
    (quantity * unit_price)::numeric(12,2) AS cost
  FROM orders
),
everyone AS (SELECT customer_id, SUM(whole) AS whole, AVG(amount) AS mean FROM cast_rows GROUP BY customer_id),
returners AS (SELECT customer_id, AVG(cost) AS returned_mean FROM cast_rows WHERE returned > 0 GROUP BY customer_id)
SELECT e.customer_id, e.whole, e.mean, r.returned_mean
FROM everyone e
LEFT JOIN returners r ON r.customer_id = e.customer_id OR (r.customer_id IS NULL AND e.customer_id IS NULL)
