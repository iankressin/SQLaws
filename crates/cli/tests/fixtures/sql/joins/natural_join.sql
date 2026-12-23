-- check: joins.toml => Proven, Proven, Proven, Violated
--   counterexample 3: /inputs/public.payments/rows/0/cells/1 = /inputs/public.payments/rows/1/cells/1
-- @law same_as("natural_join.pgsql")
-- @law returns(columns = 2)
-- @law not_null(order_id)
-- @law unique(order_id)
SELECT o.order_id, p.payment_id FROM orders o NATURAL JOIN payments p
