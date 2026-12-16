-- check: schema.toml => Violated, Violated
-- @law unique(amount)
-- @law preserves_count(payments)
SELECT amount FROM orders
