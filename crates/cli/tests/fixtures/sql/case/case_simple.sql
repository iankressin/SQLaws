-- check: schema_case.toml => Proven, Proven
-- @law returns(columns = 1)
-- @law not_null(kind)
SELECT CASE quantity WHEN 1 THEN 'single' ELSE 'bulk' END AS kind FROM orders
