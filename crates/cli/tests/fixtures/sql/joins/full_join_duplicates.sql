-- check: joins.toml --bound 2 => Proven, Proven, Violated
--   counterexample 2: /inputs/public.orders/rows/0/cells/0 = /inputs/public.orders/rows/1/cells/0
--   counterexample 2: /inputs/public.payments/rows/0/cells/1 = /inputs/public.payments/rows/1/cells/1
--   counterexample 2: column(/output, matches) = [{"Int": 4}]
-- @law same_as("full_join_duplicates.pgsql")
-- @law not_null(order_id)
-- @law same_as("full_join_duplicates_none.pgsql")
WITH per_order AS (
  SELECT order_id, COUNT(payment_id) AS matches
  FROM orders FULL JOIN payments USING (order_id)
  GROUP BY order_id
)
SELECT order_id, matches FROM per_order WHERE matches = 4
