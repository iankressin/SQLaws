-- @law no_overlap(start_hour, end_hour, behind = total)
WITH picked AS (SELECT start_hour, units FROM readings)
SELECT SUM(units) AS total FROM picked
