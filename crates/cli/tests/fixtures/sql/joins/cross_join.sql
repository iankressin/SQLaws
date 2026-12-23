-- check: joins.toml => Proven, Proven, Violated, Violated
--   counterexample 2: /inputs/public.orders/rows/0 = /inputs/public.orders/rows/1
--   counterexample 2: len(/output/rows) = 4
--   counterexample 3: len(/inputs/public.payments/rows) = 0
--   counterexample 3: len(/output/rows) = 0
-- @law same_as("joined_on_true.pgsql")
-- @law returns(columns = 2)
-- @law unique(order_id, payment_id)
-- @law same_as("left_joined_on_true.pgsql")
SELECT o.order_id, p.payment_id FROM orders o CROSS JOIN payments p
