-- check: keyed_counts.toml => Violated, Proven
--   json: /files/0/results/0/violation = "key customer_id = NULL: COUNT(*) = 0, COUNT(*) FROM public.orders = 1"
--   json: /files/0/results/0/outcome/Violated/witness/row/cells/2 = {"Int": 0}
-- @law preserves_count(orders, by = customer_id)
-- @law at_most_once(orders, by = customer_id)
SELECT customer_id FROM orders WHERE customer_id IS NOT NULL
