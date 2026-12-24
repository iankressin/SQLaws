-- check: tied_orders.toml => Violated, Inconclusive
--   line: FAIL  returns(columns = 3)  [output schema]
--   line: INCONCLUSIVE  unique(customer_id)
--   text: Reason: the verdict depends on how PostgreSQL rounds a product
-- @law returns(columns = 3)
-- @law unique(customer_id)
SELECT customer_id, fee FROM orders WHERE fee * fee = 0 AND fee <> 0
