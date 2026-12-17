-- @law safe_division()
SELECT team_id, COUNT(*) / COUNT(score) AS ratio FROM players GROUP BY team_id;
