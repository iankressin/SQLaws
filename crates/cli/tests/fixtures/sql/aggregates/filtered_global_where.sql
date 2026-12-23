-- check: nullable_orders.toml => Proven
-- @law returns(columns = 5)
WITH large AS (SELECT quantity, returned, unit_price, quantity - returned AS kept FROM orders WHERE quantity > 1)
SELECT SUM(quantity) AS total, COUNT(*) AS n, COUNT(returned) AS returns, AVG(unit_price) AS mean, MAX(kept) AS kept
FROM large
