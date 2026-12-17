-- @law on_empty(zero)
WITH totals AS (SELECT COUNT(*) AS n FROM players)
SELECT '0' AS label FROM totals;
