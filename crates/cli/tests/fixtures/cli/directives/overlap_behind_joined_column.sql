-- @law no_overlap(start_hour, end_hour, behind = total)
SELECT SUM(r.units) AS total FROM readings r JOIN outages o ON r.period = o.period
