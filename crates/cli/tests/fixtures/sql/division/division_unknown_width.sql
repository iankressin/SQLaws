-- @law unique(mean)
SELECT SUM(quantity) / COUNT(*) AS mean FROM orders
