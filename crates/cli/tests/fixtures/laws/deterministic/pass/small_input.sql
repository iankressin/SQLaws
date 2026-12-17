-- @law deterministic()
SELECT player_id FROM players WHERE player_id = 10 ORDER BY score LIMIT 1;
