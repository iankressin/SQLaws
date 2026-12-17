-- @law safe_division()
SELECT p.team_id, COUNT(q.score) FILTER (WHERE p.games > 0)::numeric / COUNT(q.score) AS share
FROM players p LEFT JOIN players q ON p.team_id = q.team_id AND FALSE
GROUP BY p.team_id;
