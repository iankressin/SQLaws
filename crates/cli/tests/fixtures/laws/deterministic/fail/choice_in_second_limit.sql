-- @law deterministic()
WITH finalists AS (SELECT player_id, score FROM players ORDER BY player_id LIMIT 2)
SELECT player_id FROM finalists ORDER BY score LIMIT 1;
