-- @law on_empty(zero)
WITH totals AS (SELECT COUNT(*) AS n FROM players)
SELECT SUM(n) AS total FROM totals;
