-- @law deterministic()
WITH best AS MATERIALIZED (SELECT player_id FROM players ORDER BY score LIMIT 1)
SELECT a.player_id FROM best AS a JOIN best AS b ON a.player_id <> b.player_id;
