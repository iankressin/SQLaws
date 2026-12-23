-- check: having.toml => Proven, Violated
--   counterexample 1: column(/inputs/public.returned_items, customer_id) = ["Null"]
--   counterexample 1: column(/output, customer_id) = ["Null"]
-- @law not_null(units)
-- @law not_null(customer_id)
SELECT customer_id, SUM(quantity) AS units
FROM returned_items GROUP BY customer_id HAVING SUM(quantity) > 0
