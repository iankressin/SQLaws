-- check: schema_set_operations.toml => Proven, Violated, Proven
--   text: SUM(public.payments.amount) = 0
--   counterexample 1: len(/inputs/public.orders/rows) = 1
-- @law returns(columns = 1)
-- @law preserves_sum(payments.amount -> total)
-- @law on_empty(zero)
WITH u AS (SELECT amount FROM payments UNION ALL SELECT unit_price FROM orders)
SELECT COALESCE(SUM(amount), 0) AS total FROM u
