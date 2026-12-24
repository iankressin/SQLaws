-- @law no_overlap(open_time, close_time, behind = total)
SELECT COUNT(*) AS total FROM raw_windows WHERE open_time >= close_time OR open_time IS NULL OR close_time IS NULL
