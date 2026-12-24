-- check: tied_orders.toml => Violated
-- check: tied_orders.toml tests/fixtures/inconclusive_alone.sql => Inconclusive, Violated
--   text: FAIL  unique(customer_id)  [counterexample found: 2 input rows]
--   text: ==> tests/fixtures/inconclusive_alone.sql (bound: 3)
-- @law unique(customer_id)
SELECT customer_id FROM orders
