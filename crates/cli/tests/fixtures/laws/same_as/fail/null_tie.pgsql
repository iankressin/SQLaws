SELECT (team_id = 1) ISNULL AS flag, team_id
FROM teams
WHERE team_id IN (1, 2)
ORDER BY 1 LIMIT 1;
