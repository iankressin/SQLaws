-- check: division.toml => Proven, Proven
-- @law safe_division()
-- @law on_empty(null)
SELECT MAX(quantity) / 2 AS half FROM orders
