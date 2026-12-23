-- check: schema_scalar.toml => Proven, Proven, Proven, Proven
-- @law same_as("scalar_sum_cte.sql")
-- @law on_empty(zero)
-- @law not_null(total)
-- @law returns(columns = 1)
SELECT (SELECT COALESCE(SUM(amount), 0) FROM payments)
  + (SELECT COALESCE(SUM(unit_price), 0) FROM orders) AS total
