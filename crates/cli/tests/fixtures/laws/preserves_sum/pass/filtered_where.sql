-- @law preserves_sum(orders.amount -> amount, filtered = true)
SELECT order_id, amount FROM orders WHERE amount > 0
