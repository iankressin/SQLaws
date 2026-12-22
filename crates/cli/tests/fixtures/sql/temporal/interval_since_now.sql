-- @law returns(columns = 1)
SELECT order_id FROM orders WHERE placed_at >= now() - INTERVAL '7 days'
