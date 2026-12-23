-- check: having.toml => Violated
--   counterexample 0: len(/inputs/public.returned_items/rows) = 2
--   counterexample 0: /inputs/public.returned_items/rows/0 = /inputs/public.returned_items/rows/1
--   counterexample 0: len(/output/rows) = 1
-- @law not_null(marker)
SELECT NULL AS marker, customer_id FROM returned_items
GROUP BY customer_id HAVING COUNT(quantity) = 2 AND MIN(quantity) = MAX(quantity)
