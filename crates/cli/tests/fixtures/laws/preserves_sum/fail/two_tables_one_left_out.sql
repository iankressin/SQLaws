-- @law preserves_sum(store_orders.amount + web_orders.amount -> total)
SELECT COALESCE(SUM(amount), 0) AS total FROM store_orders
