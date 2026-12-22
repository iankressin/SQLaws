-- check: joins.toml => Proven, Violated
--   counterexample 1: column(/inputs/public.payments, order_id) = ["Null"]
-- @law same_as("full_join_unmatched.pgsql")
-- @law not_null(order_id)
SELECT p.order_id, p.payment_id FROM orders o FULL JOIN payments p ON p.order_id = o.order_id
WHERE o.quantity IS NULL
