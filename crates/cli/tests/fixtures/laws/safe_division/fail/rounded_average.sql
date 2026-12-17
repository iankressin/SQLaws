-- @law safe_division()
SELECT 1 / (AVG(games) - 0.33333333333333333333) AS rate
FROM players WHERE team_id = 9;
