-- @law safe_division()
SELECT team_id, COUNT(score)::numeric / COUNT(*) AS share FROM players GROUP BY team_id;
