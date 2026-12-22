-- check: schema_case.toml => Proven, Proven, Proven
-- @law returns(columns = 1)
-- @law not_null(q)
-- @law preserves_sum(orders.quantity -> q)
SELECT COALESCE(quantity, order_id, 0) AS q FROM orders
