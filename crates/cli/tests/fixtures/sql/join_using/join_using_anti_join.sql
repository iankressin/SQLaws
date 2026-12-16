-- check: schema.toml => Proven, Proven, Violated
--   counterexample 2: /output/columns = ["order_id", "amount", "right_key"]
--   counterexample 2: /output/rows = [{"cells": [{"Int": 0}, {"Int": 0}, "Null"]}]
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law not_null(right_key)
SELECT order_id, o.amount, p.order_id AS right_key
FROM orders o LEFT JOIN payments p USING (order_id)
WHERE p.order_id IS NULL
