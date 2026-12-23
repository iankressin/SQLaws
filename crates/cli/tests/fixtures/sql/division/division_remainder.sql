-- check: division.toml => Proven, Proven, Proven, Violated
--   counterexample 3: column(/output, parity) = ["Null"]
-- @law safe_division()
-- @law returns(order_id integer, parity integer)
-- @law unique(order_id)
-- @law not_null(parity)
SELECT order_id, quantity % 2 AS parity FROM orders
