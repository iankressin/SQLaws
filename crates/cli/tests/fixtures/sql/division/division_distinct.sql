-- check: division.toml => Proven, Proven, Violated
-- @law safe_division()
-- @law unique(customer_id, half)
-- @law unique(customer_id)
SELECT DISTINCT customer_id, quantity / 2 AS half FROM orders
