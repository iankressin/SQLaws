-- @law deterministic()
WITH winners AS (SELECT player_id FROM players ORDER BY score DESC LIMIT 1)
SELECT COUNT(*) AS winners FROM winners;
