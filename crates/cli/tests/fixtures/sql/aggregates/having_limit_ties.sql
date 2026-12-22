-- check: having.toml --bound 2 => Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 2
-- @law deterministic()
SELECT customer_id, COUNT(*) AS n FROM orders
GROUP BY customer_id HAVING COUNT(*) > 0 ORDER BY n LIMIT 1
