-- check: schema_case.toml => Proven, Proven, Violated
--   counterexample 2: len(/inputs/public.orders/rows) = 1
--   counterexample 2: len(/output/rows) = 0
-- @law returns(columns = 1)
-- @law unique(order_id)
-- @law preserves_count(orders)
SELECT order_id FROM orders WHERE CASE WHEN quantity > 1 THEN TRUE ELSE FALSE END
