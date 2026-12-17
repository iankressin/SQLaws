-- @law on_empty(null)
WITH totals AS (SELECT COUNT(*) AS n FROM players)
SELECT p.score FROM totals t LEFT JOIN players p ON p.team_id = t.n;
