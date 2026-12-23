-- check: keyed_counts.toml => Violated
--   json: /files/0/results/0/outcome/Violated/witness/row/cells/1 = {"Int": 0}
--   json: /files/0/results/0/outcome/Violated/witness/row/cells/2 = {"Int": 1}
--   counterexample 0: len(/inputs/public.payments/rows) = 0
-- @law at_most_once(payments, by = order_id)
SELECT order_id FROM orders
