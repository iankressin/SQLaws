-- check: joins.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.payments/rows) = 0
-- @law same_as("natural_join_unshared.pgsql")
-- @law same_as("natural_left_join_unshared.pgsql")
SELECT s.store_id, p.payment_id FROM stores s NATURAL JOIN payments p
