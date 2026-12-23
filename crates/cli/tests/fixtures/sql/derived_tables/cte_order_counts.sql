-- check: derived_tables.toml => Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 0
-- @law at_least_once(customers, by = customer_id)
WITH t AS (
    SELECT customer_id, COUNT(order_id) AS n FROM orders GROUP BY customer_id
)
SELECT c.customer_id, t.n FROM customers c JOIN t ON t.customer_id = c.customer_id
