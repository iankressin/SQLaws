-- check: division.toml => Violated
-- @law preserves_count(customers)
SELECT customer_id FROM customers WHERE -7 / 2 = -4
