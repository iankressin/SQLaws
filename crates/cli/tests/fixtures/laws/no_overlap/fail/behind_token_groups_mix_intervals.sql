-- @law no_overlap(open_time, close_time, behind = total)
SELECT token, COUNT(*) AS total FROM candles GROUP BY token
