-- @law safe_division()
SELECT player_id, score::numeric / NULLIF(games, 0) AS rate FROM players;
