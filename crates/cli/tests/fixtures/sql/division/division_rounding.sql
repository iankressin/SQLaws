-- check: division.toml => Proven, Proven
-- @law safe_division()
-- @law preserves_count(customers)
SELECT customer_id FROM customers
WHERE 1 / 3.0 = 0.33333333333333333333 AND 2 / 3.0 = 0.66666666666666666667
  AND -2 / 3.0 = -0.66666666666666666667 AND 10.0 / 4 = 2.5
