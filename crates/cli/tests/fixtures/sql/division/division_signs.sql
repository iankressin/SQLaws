-- check: division.toml => Proven, Proven
-- @law safe_division()
-- @law preserves_count(customers)
SELECT customer_id FROM customers
WHERE -7 / 2 = -3 AND 7 / -2 = -3 AND -7 / -2 = 3
  AND -7 % 2 = -1 AND 7 % -2 = 1 AND -7 % -2 = -1
