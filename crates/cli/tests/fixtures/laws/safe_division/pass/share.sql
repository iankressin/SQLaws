-- @law safe_division()
SELECT COUNT(score)::numeric / NULLIF(COUNT(*), 0) AS share FROM players;
