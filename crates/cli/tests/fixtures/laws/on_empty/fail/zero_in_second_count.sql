-- @law on_empty(zero)
WITH totals AS (SELECT COUNT(*) AS n FROM players)
SELECT COUNT(*) AS n FROM totals;
