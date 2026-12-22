-- @law returns(columns = 2)
SELECT p.payment_id, p.paid_at - o.placed_at AS elapsed FROM payments p JOIN orders o ON o.order_id = p.order_id
