-- @law preserves_sum(db.analytics.orders.amount -> total)
SELECT order_id, amount AS total
FROM analytics.orders
