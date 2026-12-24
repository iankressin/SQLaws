-- @law no_overlap(open_time, close_time, behind = total)
SELECT COUNT(*) FILTER (WHERE token = 'BTC' AND interval = 60) AS total FROM candles
