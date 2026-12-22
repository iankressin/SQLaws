-- @law same_as("top3_ref.sql")
SELECT player_id, score FROM players ORDER BY score ASC, player_id LIMIT 3;
