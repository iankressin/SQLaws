-- @law safe_division()
SELECT DISTINCT team_id, score / games AS rate FROM players ORDER BY team_id LIMIT 1;
