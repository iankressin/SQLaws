-- @law safe_division()
SELECT p.player_id, 1 / COUNT(q.player_id) AS share
FROM players p LEFT JOIN players q
  ON p.team_id = q.team_id AND p.player_id <> q.player_id
GROUP BY p.player_id;
