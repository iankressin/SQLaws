-- @law no_overlap(open_time, close_time, behind = total)
SELECT (SELECT COUNT(*) FROM candles WHERE interval = 60) + (SELECT COUNT(*) FROM candles WHERE interval = 1440) AS total
