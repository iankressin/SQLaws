-- @law safe_division()
SELECT 1 / COALESCE(1 - 1, games) AS value FROM players WHERE FALSE;
