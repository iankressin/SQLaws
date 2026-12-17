-- @law deterministic()
SELECT player_id, score FROM players ORDER BY score DESC NULLS LAST LIMIT 1;
