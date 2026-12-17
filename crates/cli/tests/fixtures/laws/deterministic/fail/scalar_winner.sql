-- @law deterministic()
SELECT player_id FROM players
WHERE player_id = (SELECT player_id FROM players ORDER BY score DESC NULLS LAST LIMIT 1);
