-- check: nullable_orders.toml => Proven
-- @law returns(columns = 3)
WITH computed AS (SELECT quantity + 1 AS q, returned FROM orders)
SELECT q, COUNT(*) AS n, SUM(returned) AS returned FROM computed GROUP BY q
