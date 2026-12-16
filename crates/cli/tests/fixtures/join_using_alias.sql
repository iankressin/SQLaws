-- check: schema.toml => Proven, Proven, Proven, Violated
--   counterexample 3: /output/columns = ["order_id", "merged_id", "amount", "right_key"]
--   counterexample 3: /output/rows = [{"cells": [{"Int": 0}, {"Int": 0}, {"Int": 0}, "Null"]}]
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law not_null(merged_id)
-- @law not_null(right_key)
SELECT j.*, j.order_id AS merged_id, o.amount, p.order_id AS right_key
FROM orders o LEFT JOIN payments p USING (order_id) AS j
WHERE p.order_id IS NULL
