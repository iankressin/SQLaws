-- @law no_overlap(open_time, close_time, behind = total)
SELECT token, interval, COUNT(*) AS total FROM candles GROUP BY token, interval
