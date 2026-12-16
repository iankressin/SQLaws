-- check: schema.toml => Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 2
--   counterexample 0: /inputs/public.orders/rows/0/cells/1 = /inputs/public.orders/rows/1/cells/1
--   counterexample 0: /inputs/public.orders/rows/0/cells/0 != /inputs/public.orders/rows/1/cells/0
--   counterexample 0: /output/rows = [{"cells": ["Null"]}]
-- @law not_null(marker)
WITH a AS (SELECT order_id FROM orders ORDER BY amount LIMIT 1),
     b AS (SELECT order_id FROM orders ORDER BY amount LIMIT 1)
SELECT NULL AS marker FROM a JOIN b ON a.order_id <> b.order_id
