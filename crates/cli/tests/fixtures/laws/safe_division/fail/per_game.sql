-- @law safe_division()
SELECT player_id, score::numeric / games AS rate FROM players;
