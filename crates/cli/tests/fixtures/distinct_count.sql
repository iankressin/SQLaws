-- check: schema.toml => Violated, Proven, Proven
--   counterexample 0: len(/output/rows) = 2
--   counterexample 0: /output/rows/0/cells/1 = /output/rows/1/cells/1
--   counterexample 0: /output/rows/0/cells/2 != /output/rows/1/cells/2
-- @law unique(n)
-- @law unique(all_n)
-- @law not_null(n)
SELECT o.order_id, COUNT(DISTINCT p.amount) AS n, COUNT(ALL p.amount) AS all_n
FROM orders o JOIN orders p ON o.order_id <= p.order_id
GROUP BY o.order_id
