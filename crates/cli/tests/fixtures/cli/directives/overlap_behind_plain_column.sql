-- @law no_overlap(start_hour, end_hour, behind = period)
SELECT period, SUM(units) AS total FROM readings GROUP BY period
