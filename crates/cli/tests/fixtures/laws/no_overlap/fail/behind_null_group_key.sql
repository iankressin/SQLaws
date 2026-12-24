-- @law no_overlap(open_time, close_time, behind = total)
SELECT token, COUNT(*) AS total FROM raw_windows WHERE token IS NULL GROUP BY token
