-- check: keyed_counts.toml => Violated
--   json: /files/0/results/0/outcome/Violated/witness/row/cells/1 = {"Int": 1}
--   json: /files/0/results/0/outcome/Violated/witness/row/cells/2 = {"Int": 2}
--   counterexample 0: len(/output/rows) = 2
-- @law preserves_count(orders, by = order_id)
SELECT o.order_id FROM orders o LEFT JOIN payments p ON p.order_id = o.order_id
