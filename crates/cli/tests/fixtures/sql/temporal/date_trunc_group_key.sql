-- @law unique(day)
SELECT date_trunc('day', placed_at) AS day, COUNT(*) AS orders FROM orders GROUP BY date_trunc('day', placed_at)
