-- @law safe_division()
SELECT 1 / COALESCE(NULL::integer + games, 0) AS value FROM players WHERE FALSE;
