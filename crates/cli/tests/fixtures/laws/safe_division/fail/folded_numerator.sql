-- @law safe_division()
SELECT COALESCE(1, score) / 0 AS value FROM players WHERE FALSE;
