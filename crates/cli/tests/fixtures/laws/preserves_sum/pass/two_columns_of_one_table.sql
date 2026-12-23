-- @law preserves_sum(store_orders.amount + store_orders.tax -> total)
SELECT COALESCE(SUM(amount), 0) + COALESCE(SUM(tax), 0) AS total FROM store_orders
