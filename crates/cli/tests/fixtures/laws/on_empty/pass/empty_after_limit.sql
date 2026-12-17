-- @law on_empty(no_rows)
SELECT COUNT(*) AS n FROM players ORDER BY n LIMIT 0;
