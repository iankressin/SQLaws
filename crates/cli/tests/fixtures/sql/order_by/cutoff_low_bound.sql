-- @bound 2
-- @law deterministic()
-- @law on_empty(no_rows)
SELECT player_id, score FROM players ORDER BY score DESC, player_id LIMIT 3;
