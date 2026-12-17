-- @law safe_division()
SELECT COUNT(score)::numeric / COUNT(*) AS share FROM players;
