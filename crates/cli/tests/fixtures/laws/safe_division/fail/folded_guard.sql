-- @law safe_division()
SELECT 0 / NULLIF(0, COALESCE(1, score)) AS value FROM players WHERE FALSE;
