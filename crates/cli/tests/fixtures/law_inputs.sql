-- check: schema.toml => Violated, Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 2
--   counterexample 0: keys(/inputs) = ["public.orders"]
--   counterexample 1: keys(/inputs) = ["public.orders", "public.payments"]
-- @law unique(amount)
-- @law preserves_count(payments)
SELECT amount FROM orders
