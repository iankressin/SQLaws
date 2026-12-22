-- check: schema_case.toml => Proven
-- @law safe_division()
SELECT CASE WHEN TRUE THEN 1 ELSE 1 / 0 END AS price FROM orders
