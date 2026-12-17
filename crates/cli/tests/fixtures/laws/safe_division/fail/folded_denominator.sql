-- @law safe_division()
SELECT 1 / COALESCE(0, games) AS value FROM players WHERE FALSE;
