-- check: distinct_on.toml --bound 2 => Proven
-- @law same_as("row_number_filtered.pgsql")
SELECT DISTINCT ON (o.customer_id) o.customer_id, o.quantity,
  SUM(o.quantity * o.unit_price) FILTER (WHERE o.unit_price > 0) AS spent
FROM orders o
GROUP BY o.customer_id, o.quantity
HAVING COUNT(*) FILTER (WHERE o.unit_price > 0) > 0
ORDER BY o.customer_id, o.quantity DESC
