-- Order totals query
-- @law unique(order_id)
-- @law not_null(ordr_id)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
