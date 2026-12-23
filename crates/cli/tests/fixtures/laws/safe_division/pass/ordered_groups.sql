-- @law safe_division()
SELECT team_id, SUM(amount) / NULLIF(SUM(games), 0) AS rate
FROM players GROUP BY team_id ORDER BY team_id;
