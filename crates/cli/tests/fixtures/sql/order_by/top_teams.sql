-- @law deterministic()
SELECT team_id, SUM(score) AS total FROM players GROUP BY team_id ORDER BY total DESC LIMIT 3;
