-- check: schema_case.toml => Proven
-- @law preserves_count(orders)
SELECT CASE WHEN quantity <> 0 THEN quantity END AS q FROM orders
