-- check: derived_tables.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.orders/rows) = 2
--   counterexample 1: /output/rows/0/cells/0 = /output/rows/1/cells/0
-- @law same_as("cte_duplicates.sql")
-- @law unique(buyer)
SELECT buyer FROM (SELECT customer_id FROM orders) AS o (buyer)
