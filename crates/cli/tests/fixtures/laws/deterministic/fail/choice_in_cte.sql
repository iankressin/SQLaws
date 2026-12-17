-- @law deterministic()
WITH top_player AS (SELECT player_id, score FROM players ORDER BY score LIMIT 1)
SELECT player_id FROM top_player;
