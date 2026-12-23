-- check: schema_scalar.toml => Proven
-- @law safe_division()
SELECT o.quantity / (SELECT COUNT(*) FROM orders) AS share FROM orders o
