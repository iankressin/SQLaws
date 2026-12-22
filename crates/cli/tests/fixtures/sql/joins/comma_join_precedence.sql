-- check: joins.toml --bound 2 => Proven, Violated
--   counterexample 1: len(/inputs/public.stores/rows) = 1
--   counterexample 1: column(/output, store_id) = [{"Int": 0}]
--   counterexample 1: column(/output, quantity) = ["Null"]
-- @law same_as("right_join_first.pgsql")
-- @law same_as("cross_join_first.pgsql")
SELECT s.store_id, o.quantity, p.payment_id
FROM stores s, orders o RIGHT JOIN payments p ON p.order_id = o.order_id
