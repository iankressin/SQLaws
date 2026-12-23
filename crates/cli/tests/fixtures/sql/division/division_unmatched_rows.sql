-- check: division.toml => Proven, Violated
--   counterexample 1: column(/output, half) = ["Null"]
-- @law safe_division()
-- @law not_null(half)
SELECT c.customer_id, o.order_id / 2 AS half
FROM customers c LEFT JOIN orders o ON o.customer_id = c.customer_id
