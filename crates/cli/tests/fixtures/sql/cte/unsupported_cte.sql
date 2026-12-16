-- @law unique(order_id)
WITH RECURSIVE cte AS (SELECT order_id, amount FROM orders)
SELECT order_id FROM cte
