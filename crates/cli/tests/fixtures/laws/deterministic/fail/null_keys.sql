-- @law deterministic()
SELECT player_id FROM players WHERE score IS NULL ORDER BY score LIMIT 1;
