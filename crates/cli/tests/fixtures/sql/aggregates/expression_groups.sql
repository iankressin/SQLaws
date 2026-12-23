-- check: nullable_orders.toml => Proven, Proven, Violated
--   counterexample 2: column(/inputs/public.orders, quantity) = ["Null"]
--   counterexample 2: column(/output, n) = [{"Int": 1}]
-- @law same_as("expression_groups_cte.sql")
-- @law unique(q)
-- @law not_null(q)
SELECT quantity + 1 AS q, COUNT(*) AS n, SUM(returned) AS returned
FROM orders GROUP BY quantity + 1
