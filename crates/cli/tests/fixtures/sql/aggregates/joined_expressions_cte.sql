-- check: nullable_orders.toml => Proven
-- @law returns(columns = 4)
WITH pairs AS (
  SELECT c.customer_id, o.quantity AS ordered, c.quantity AS allowed, o.quantity - c.quantity AS extra
  FROM customers c LEFT JOIN orders o ON o.customer_id = c.customer_id
),
totals AS (SELECT customer_id, SUM(extra) AS extra, SUM(ordered) AS ordered FROM pairs GROUP BY customer_id),
over AS (SELECT customer_id, MAX(allowed) AS exceeded FROM pairs WHERE ordered > allowed GROUP BY customer_id)
SELECT t.customer_id, t.extra, t.ordered, e.exceeded FROM totals t LEFT JOIN over e ON e.customer_id = t.customer_id
