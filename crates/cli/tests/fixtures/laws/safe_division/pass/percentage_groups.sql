-- @law safe_division()
SELECT team_id, COUNT(*) FILTER (WHERE score IS NULL)::numeric / COUNT(*) AS missing
FROM players GROUP BY team_id;
