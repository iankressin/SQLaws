-- @law no_overlap(start_hour, end_hour, behind = total)
WITH p AS (SELECT period, SUM(units) AS units FROM readings GROUP BY period)
SELECT COALESCE(SUM(units), 0) AS total FROM p
