-- @law returns(columns = 1)
SELECT order_id FROM orders
WHERE placed_at >= TIMESTAMPTZ '2026-11-08 00:00+00' - INTERVAL (0) '1.5 seconds'
