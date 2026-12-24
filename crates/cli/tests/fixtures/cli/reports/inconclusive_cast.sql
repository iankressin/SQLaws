-- check: tied_orders.toml => Violated, Inconclusive
--   text: FAIL  unique(customer_id)  [counterexample found: 2 input rows]
--   line: INCONCLUSIVE  finite(fee)
--   text: Reason: a rounding cast raises an error on every database found that breaks this law
-- @law unique(customer_id)
-- @law finite(fee)
SELECT customer_id, fee, fee::numeric(10,2) AS rounded_fee
FROM orders WHERE fee <> 'NaN'::numeric
