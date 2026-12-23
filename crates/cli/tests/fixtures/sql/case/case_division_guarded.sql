-- check: schema_case.toml => Proven
-- @law safe_division()
SELECT CASE WHEN quantity <> 0 THEN unit_price / quantity END AS price FROM orders
