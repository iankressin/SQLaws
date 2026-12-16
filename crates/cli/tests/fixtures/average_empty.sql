-- check: schema_numeric.toml => Violated, Violated, Proven
-- @law not_null(mean_amount)
-- @law not_null(mean_fee)
-- @law not_null(row_count)
SELECT AVG(amount) AS mean_amount, AVG(fee_rate) AS mean_fee, COUNT(*) AS row_count
FROM orders
