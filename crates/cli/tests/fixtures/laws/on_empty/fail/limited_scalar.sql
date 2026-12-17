-- @law on_empty(zero)
SELECT COUNT(*) AS n FROM players ORDER BY n LIMIT 0;
