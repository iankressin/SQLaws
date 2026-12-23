-- check: having.toml => Violated
--   counterexample 0: len(/output/rows) = 0
-- @law preserves_sum(orders.quantity -> units, by = customer_id, filtered = true)
SELECT customer_id, SUM(quantity) AS units FROM orders
GROUP BY customer_id HAVING customer_id > 0
