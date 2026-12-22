-- @law not_null(kind)
SELECT CASE WHEN quantity THEN 'bulk' ELSE 'single' END AS kind FROM orders
