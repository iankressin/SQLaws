-- check: joins.toml => Proven, Proven, Violated, Violated
--   counterexample 2: len(/output/rows) = 0
--   counterexample 3: column(/output, order_id) = ["Null"]
-- @law unique(order_id)
-- @law at_least_once(payments -> payment_count, by = order_id, filtered = true)
-- @law at_least_once(payments -> payment_count, by = order_id)
-- @law not_null(order_id)
SELECT order_id, COUNT(payment_id) AS payment_count
FROM orders FULL JOIN payments USING (order_id)
WHERE payment_id > 0
GROUP BY order_id
