-- check: distinct_on.toml --bound 2 => Proven, Violated
-- @law same_as("row_number_filtered.pgsql")
-- @law same_as("row_number_filtered_all.pgsql")
WITH ranked AS (
  SELECT o.customer_id, o.quantity, SUM(o.quantity * o.unit_price) FILTER (WHERE o.unit_price > 0) AS spent,
         row_number() OVER (PARTITION BY o.customer_id ORDER BY o.quantity DESC) AS rn
  FROM orders o
  GROUP BY o.customer_id, o.quantity
  HAVING COUNT(*) FILTER (WHERE o.unit_price > 0) > 0
)
SELECT customer_id, quantity, spent FROM ranked WHERE rn = 1
