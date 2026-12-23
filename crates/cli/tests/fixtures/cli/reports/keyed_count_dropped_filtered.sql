-- check: keyed_counts.toml => Violated, Violated
--   json: /files/0/results/0/violation = "key order_id = 7: COUNT(*) = 0, COUNT(*) FROM public.orders (filtered) = 1"
--   json: /files/0/results/0/outcome/Violated/witness/row/cells/2 = {"Int": 0}
--   json: /files/0/results/1/violation = "key order_id = 7: COUNT(*) = 0, COUNT(*) FROM public.orders (filtered) = 1"
--   json: /files/0/results/1/outcome/Violated/witness/row/cells/2 = {"Int": 0}
-- @law preserves_count(orders, by = order_id, filtered = true)
-- @law at_least_once(orders, by = order_id, filtered = true)
SELECT o.order_id FROM orders o
WHERE o.order_id = 7 AND EXISTS (SELECT 1 FROM payments p WHERE p.order_id = o.order_id)
