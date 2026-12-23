-- check: distinct_on.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.orders/rows) = 2
--   counterexample 1: len(/output/rows) = 1
-- @law unique(customer_id)
-- @law deterministic()
SELECT DISTINCT ON (customer_id) customer_id, order_id FROM orders ORDER BY customer_id, placed_at DESC
