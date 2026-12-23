-- check: nullable_orders.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.orders/rows) = 1
--   counterexample 1: column(/output, n) = [{"Int": 0}]
-- @law on_empty(zero)
-- @law preserves_count(orders -> n, filtered = true)
SELECT COUNT(*) FILTER (WHERE quantity > 1) AS n FROM orders
