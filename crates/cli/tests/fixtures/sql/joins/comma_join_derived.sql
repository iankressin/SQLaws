-- check: joins.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.payments/rows) = 0
-- @law same_as("comma_join_derived.pgsql")
-- @law same_as("comma_join_derived_paid.pgsql")
SELECT o.order_id, d.n FROM orders o, (SELECT COUNT(*) AS n FROM payments) d
