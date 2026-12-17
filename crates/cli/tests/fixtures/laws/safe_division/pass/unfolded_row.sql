-- @law safe_division()
SELECT 1 / COALESCE(games, 0) AS value FROM players WHERE FALSE;
