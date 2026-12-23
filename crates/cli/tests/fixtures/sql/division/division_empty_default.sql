-- check: division.toml => Proven, Proven
-- @law safe_division()
-- @law on_empty(zero)
SELECT COALESCE(MAX(quantity) / 2, 0) AS half FROM orders
