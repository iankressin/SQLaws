-- @law no_overlap(open_time, close_time, behind = total)
SELECT COUNT(*) AS total FROM candles WHERE token = 'BTC' AND interval = 60
