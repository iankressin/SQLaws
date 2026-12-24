-- @law no_overlap(open_time, close_time, behind = total)
SELECT token, COUNT(*) AS total FROM candles WHERE interval = 60 GROUP BY token
