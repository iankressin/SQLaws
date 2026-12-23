-- check: nullable_orders.toml --bound 2 => Proven, Violated
--   counterexample 1: len(/output/rows) = 0
-- @law same_as("having_filtered_product.pgsql")
-- @law same_as("having_filtered_product_loose.pgsql")
SELECT o.customer_id, SUM(o.quantity * o.unit_price) AS total
FROM orders o
GROUP BY o.customer_id
HAVING o.customer_id IS NOT NULL AND SUM(o.quantity) FILTER (WHERE o.quantity > 1) > 2
