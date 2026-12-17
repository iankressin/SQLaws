-- @law safe_division()
SELECT 1 / NULLIF(0, NULL) AS value FROM players WHERE FALSE;
