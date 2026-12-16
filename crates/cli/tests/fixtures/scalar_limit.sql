-- check: schema.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.orders/rows) = 2
--   counterexample 1: len(/output/rows) = 1
-- @law unique(k)
-- @law not_null(marker)
SELECT 1 AS k, NULL AS marker FROM orders o
WHERE o.order_id = (SELECT order_id FROM orders ORDER BY amount DESC LIMIT 1)
  AND EXISTS (
    SELECT 1 FROM orders r WHERE r.amount = o.amount AND r.order_id <> o.order_id
  )
